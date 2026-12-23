//! Measuring how well an agent does.

use crate::{Agent, Cost, Error, FileJournal, MemoryJournal, Report, Runtime, Usage};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fmt::{self, Write},
    io,
    path::PathBuf,
    sync::Arc,
};
use tokio::{sync::Semaphore, task::JoinSet, time::Instant};

/// Decides whether a run succeeded.
#[async_trait]
pub trait Grader: Send + Sync + 'static {
    /// `Err` explains what was wrong.
    async fn grade(&self, report: &Report) -> Result<(), String>;
}

struct FnGrader<F>(F);

#[async_trait]
impl<F: Fn(&Report) -> Result<(), String> + Send + Sync + 'static> Grader for FnGrader<F> {
    async fn grade(&self, report: &Report) -> Result<(), String> {
        (self.0)(report)
    }
}

/// One task and how to judge it.
#[derive(Clone)]
pub struct Case {
    name: String,
    input: String,
    grader: Arc<dyn Grader>,
}

impl Case {
    /// A case with a custom grader, which may itself call a model.
    pub fn new(name: impl Into<String>, input: impl Into<String>, grader: impl Grader) -> Self {
        Self {
            name: name.into(),
            input: input.into(),
            grader: Arc::new(grader),
        }
    }

    /// A case judged by a function.
    pub fn check(
        name: impl Into<String>,
        input: impl Into<String>,
        check: impl Fn(&Report) -> Result<(), String> + Send + Sync + 'static,
    ) -> Self {
        Self::new(name, input, FnGrader(check))
    }

    /// Passes if the final answer contains `text`.
    pub fn contains(
        name: impl Into<String>,
        input: impl Into<String>,
        text: impl Into<String>,
    ) -> Self {
        let text = text.into();
        Self::check(name, input, move |r| match r.answer() {
            Some(a) if a.contains(&text) => Ok(()),
            Some(a) => Err(format!("{text:?} not found in {a:?}")),
            None => Err(format!("no answer: {:?}", r.outcome)),
        })
    }
}

/// A set of cases for one agent.
#[derive(Clone)]
pub struct Suite {
    /// What is being evaluated.
    pub agent: Agent,
    /// The cases. Names must be unique.
    pub cases: Vec<Case>,
    /// Runs per case. Models are random, so one is rarely enough.
    pub trials: u32,
    /// Runs in progress at once.
    pub concurrency: usize,
    /// Where to keep journals. If set, an interrupted evaluation continues
    /// where it stopped and finished runs are not paid for twice.
    pub journals: Option<PathBuf>,
}

/// The result of one trial.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// The grader accepted it.
    Pass,
    /// The grader rejected it.
    Fail(String),
    /// It could not be judged. Not counted as a failure of the agent.
    Error(String),
}

/// Results for one case.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CaseResult {
    /// Case name.
    pub name: String,
    /// One verdict per trial.
    pub verdicts: Vec<Verdict>,
}

/// Results for a suite.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvalReport {
    /// Model evaluated.
    pub model: String,
    /// Results by case, in suite order.
    pub cases: Vec<CaseResult>,
    /// Tokens used by runs that finished.
    pub usage: Usage,
    /// Their cost, if known.
    pub cost: Option<Cost>,
    /// Median time per run executed now, in milliseconds.
    pub p50_ms: u64,
    /// 95th percentile of the same.
    pub p95_ms: u64,
}

/// A pass rate with its 95% confidence interval.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rate {
    /// Passes.
    pub passed: u32,
    /// Trials that could be judged.
    pub judged: u32,
    /// Lower bound.
    pub low: f64,
    /// Upper bound.
    pub high: f64,
}

impl Rate {
    /// Uses the Wilson score interval, which behaves well for few trials and
    /// for rates near 0 and 1.
    pub fn new(passed: u32, judged: u32) -> Self {
        let (low, high) = if judged == 0 {
            (0.0, 1.0)
        } else {
            let (n, z) = (f64::from(judged), 1.96f64);
            let p = f64::from(passed) / n;
            let mid = p + z * z / (2.0 * n);
            let half = z * (p * (1.0 - p) / n + z * z / (4.0 * n * n)).sqrt();
            let scale = 1.0 + z * z / n;
            (
                ((mid - half) / scale).max(0.0),
                ((mid + half) / scale).min(1.0),
            )
        };
        Self {
            passed,
            judged,
            low,
            high,
        }
    }
}

impl fmt::Display for Rate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let p = f64::from(self.passed) / f64::from(self.judged.max(1));
        write!(
            f,
            "{}/{} = {:.0}% (95% CI {:.0}–{:.0}%)",
            self.passed,
            self.judged,
            p * 100.0,
            self.low * 100.0,
            self.high * 100.0
        )
    }
}

impl CaseResult {
    /// Pass rate over trials that could be judged.
    pub fn rate(&self) -> Rate {
        let count = |f: fn(&Verdict) -> bool| self.verdicts.iter().filter(|v| f(v)).count() as u32;
        Rate::new(
            count(|v| *v == Verdict::Pass),
            count(|v| !matches!(v, Verdict::Error(_))),
        )
    }
}

impl EvalReport {
    /// Pass rate over all trials that could be judged.
    pub fn rate(&self) -> Rate {
        let rates = self.cases.iter().map(CaseResult::rate);
        let (p, j) = rates.fold((0, 0), |(p, j), r| (p + r.passed, j + r.judged));
        Rate::new(p, j)
    }

    /// Cases that are worse than in `baseline` beyond doubt: their confidence
    /// intervals do not overlap. Small drops need more trials to show.
    pub fn regressions<'a>(&'a self, baseline: &EvalReport) -> Vec<&'a CaseResult> {
        let worse = |c: &&CaseResult| {
            let old = baseline.cases.iter().find(|b| b.name == c.name);
            old.is_some_and(|b| c.rate().high < b.rate().low)
        };
        self.cases.iter().filter(worse).collect()
    }

    /// A Markdown summary.
    pub fn to_markdown(&self) -> String {
        let mut s = format!("**{}**: {}\n\n", self.model, self.rate());
        let cost = self.cost.map_or("unknown".into(), |c| c.to_string());
        let _ = writeln!(
            s,
            "{} tokens, cost {cost}, p50 {} ms, p95 {} ms\n\n| Case | Passed | First problem |\n|---|---|---|",
            self.usage.total(),
            self.p50_ms,
            self.p95_ms
        );
        for c in &self.cases {
            let problem = c.verdicts.iter().find_map(|v| match v {
                Verdict::Pass => None,
                Verdict::Fail(m) => Some(m.clone()),
                Verdict::Error(m) => Some(format!("error: {m}")),
            });
            let problem = problem
                .unwrap_or_default()
                .replace('|', "\\|")
                .replace('\n', " ");
            let _ = writeln!(s, "| {} | {} | {problem} |", c.name, c.rate());
        }
        s
    }
}

impl Suite {
    /// A suite of 5 trials per case, 16 at a time, without journals.
    pub fn new(agent: Agent, cases: Vec<Case>) -> Self {
        Self {
            agent,
            cases,
            trials: 5,
            concurrency: 16,
            journals: None,
        }
    }

    /// Runs everything. Problems in single trials are recorded, not returned.
    ///
    /// # Errors
    /// If case names are not unique file names, or the journal directory
    /// cannot be created.
    pub async fn run(&self, runtime: &Runtime) -> io::Result<EvalReport> {
        let mut seen = BTreeSet::new();
        for c in &self.cases {
            let ok = |b: u8| b.is_ascii_alphanumeric() || b == b'-' || b == b'_';
            if c.name.is_empty() || !c.name.bytes().all(ok) || !seen.insert(&c.name) {
                let m = format!(
                    "case name {:?} is empty, repeated or not [A-Za-z0-9_-]",
                    c.name
                );
                return Err(io::Error::new(io::ErrorKind::InvalidInput, m));
            }
        }
        if let Some(dir) = &self.journals {
            std::fs::create_dir_all(dir)?;
        }
        let slots = Arc::new(Semaphore::new(self.concurrency.max(1)));
        let mut set = JoinSet::new();
        for (i, case) in self.cases.iter().enumerate() {
            for trial in 0..self.trials {
                let (rt, agent, case) = (runtime.clone(), self.agent.clone(), case.clone());
                let (slots, dir) = (slots.clone(), self.journals.clone());
                set.spawn(async move {
                    let _slot = slots.acquire_owned().await;
                    let path = dir.map(|d| d.join(format!("{}-{trial}.jsonl", case.name)));
                    let start = Instant::now();
                    let result = execute(&rt, &agent, &case.input, path).await;
                    let ms = start.elapsed().as_millis() as u64;
                    let (verdict, report) = match result {
                        Err(e) => (Verdict::Error(e.to_string()), None),
                        Ok(r) => match case.grader.grade(&r).await {
                            Ok(()) => (Verdict::Pass, Some(r)),
                            Err(m) => (Verdict::Fail(m), Some(r)),
                        },
                    };
                    (i, trial as usize, verdict, report, ms)
                });
            }
        }
        // A trial that panics leaves its placeholder behind.
        let placeholder = Verdict::Error("the grader panicked".into());
        let mut out = EvalReport {
            model: self.agent.model.clone(),
            cases: (self.cases.iter())
                .map(|c| CaseResult {
                    name: c.name.clone(),
                    verdicts: vec![placeholder.clone(); self.trials as usize],
                })
                .collect(),
            usage: Usage::default(),
            cost: Some(Cost(0)),
            p50_ms: 0,
            p95_ms: 0,
        };
        let mut times = Vec::new();
        while let Some(done) = set.join_next().await {
            let Ok((i, trial, verdict, report, ms)) = done else {
                continue;
            };
            out.cases[i].verdicts[trial] = verdict;
            times.push(ms);
            if let Some(r) = report {
                out.usage += r.usage;
                out.cost = out.cost.zip(r.cost).map(|(a, b)| a + b);
            }
        }
        times.sort_unstable();
        let at = |q: f64| times.get((times.len().saturating_sub(1) as f64 * q).round() as usize);
        out.p50_ms = at(0.5).copied().unwrap_or(0);
        out.p95_ms = at(0.95).copied().unwrap_or(0);
        Ok(out)
    }
}

async fn execute(
    rt: &Runtime,
    agent: &Agent,
    input: &str,
    path: Option<PathBuf>,
) -> Result<Report, Error> {
    match path {
        Some(p) => {
            let journal = FileJournal::open(p).map_err(Error::Journal)?;
            rt.run(agent, input, journal).await
        }
        None => rt.run(agent, input, MemoryJournal::new()).await,
    }
}
