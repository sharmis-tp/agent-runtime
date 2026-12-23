//! Carries out the steps that [`State`] decides on.

use crate::{
    event::{Event, Outcome, Record, Stop, VERSION},
    state::{fingerprint, CallState, State, Step},
    tool::OnInterrupt,
    Cost, Journal, Message, Prices, Provider, ProviderError, Request, Response, ToolOutput,
    Toolbox, Usage,
};
use futures::{FutureExt, StreamExt};
use serde::{Deserialize, Serialize};
use std::{
    fmt,
    hash::{BuildHasher, RandomState},
    io,
    panic::AssertUnwindSafe,
    sync::Arc,
    time::Duration,
};
use tokio::{
    sync::Semaphore,
    time::{timeout, timeout_at, Instant},
};
use tracing::{debug, info, info_span, warn, Instrument};

/// What to run. It is stored in the journal, so it holds no secrets.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Agent {
    /// Model id.
    pub model: String,
    /// System prompt.
    pub system: String,
    /// Output limit for each reply.
    pub max_tokens: u32,
    /// Reasoning effort, if the provider supports it.
    pub effort: Option<String>,
    /// When to give up.
    pub limits: Limits,
}

impl Agent {
    /// An agent with default limits and 16,000 output tokens per reply.
    pub fn new(model: impl Into<String>, system: impl Into<String>) -> Self {
        Self {
            model: model.into(),
            system: system.into(),
            max_tokens: 16_000,
            effort: None,
            limits: Limits::default(),
        }
    }
}

/// When to give up.
///
/// Token and cost budgets are checked before each model call, because usage
/// is only known afterwards. The last call can therefore exceed them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Limits {
    /// Model calls. Default 50.
    pub max_turns: u32,
    /// Tokens of all kinds, added up over the run.
    pub max_total_tokens: Option<u64>,
    /// Money. Needs a known price for the model.
    pub max_cost: Option<Cost>,
    /// Time for each attempt at the run. Default 1 hour. Restarts on resume.
    pub run_timeout: Duration,
    /// Time for one model call. Default 10 minutes.
    pub model_timeout: Duration,
    /// Time for one tool call. Default 2 minutes.
    pub tool_timeout: Duration,
    /// Tool calls running at once. Default 8.
    pub parallel_tools: usize,
    /// Longest tool output passed on, in bytes. Default 100,000. The model is
    /// told when something was left out.
    pub max_tool_output: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_turns: 50,
            max_total_tokens: None,
            max_cost: None,
            run_timeout: Duration::from_secs(3600),
            model_timeout: Duration::from_secs(600),
            tool_timeout: Duration::from_secs(120),
            parallel_tools: 8,
            max_tool_output: 100_000,
        }
    }
}

/// How to retry transient model failures: exponential backoff with jitter,
/// or whatever delay the provider asks for.
#[derive(Debug, Clone, PartialEq)]
pub struct Retry {
    /// Attempts in total. Default 5.
    pub attempts: u32,
    /// Delay before the first retry. Default 1 second.
    pub base: Duration,
    /// Longest delay. Default 60 seconds.
    pub max: Duration,
}

impl Default for Retry {
    fn default() -> Self {
        Self {
            attempts: 5,
            base: Duration::from_secs(1),
            max: Duration::from_secs(60),
        }
    }
}

/// A finished run.
#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    /// How it ended.
    pub outcome: Outcome,
    /// The whole conversation.
    pub messages: Vec<Message>,
    /// Tokens used.
    pub usage: Usage,
    /// Money spent, if every price was known.
    pub cost: Option<Cost>,
    /// Model replies.
    pub turns: u32,
    /// Tool calls answered.
    pub tool_calls: u32,
}

impl Report {
    pub(crate) fn new(s: State, outcome: Outcome) -> Self {
        Self {
            outcome,
            messages: s.messages,
            usage: s.usage,
            cost: s.cost,
            turns: s.turns,
            tool_calls: s.tool_calls,
        }
    }

    /// The final answer, if there is one.
    pub fn answer(&self) -> Option<&str> {
        match &self.outcome {
            Outcome::Completed { text } => Some(text),
            Outcome::Stopped { .. } => None,
        }
    }
}

/// A run that could not go on. It is not over: once the cause is fixed,
/// running it again with the same journal continues where it left off.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// The model could not be reached, or rejected the request.
    Provider(ProviderError),
    /// The journal could not be read or written.
    Journal(io::Error),
    /// The journal's events make no sense.
    InvalidJournal(String),
    /// The journal belongs to a run with a different agent, tools or input.
    Mismatch(&'static str),
    /// A cost budget was set for a model with no known price.
    UnknownPrice(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Provider(e) => write!(f, "model call failed: {e}"),
            Error::Journal(e) => write!(f, "journal: {e}"),
            Error::InvalidJournal(m) => write!(f, "invalid journal: {m}"),
            Error::Mismatch(what) => write!(f, "journal was written with a different {what}"),
            Error::UnknownPrice(m) => write!(f, "cost budget set, but no price known for {m}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Provider(e) => Some(e),
            Error::Journal(e) => Some(e),
            _ => None,
        }
    }
}

/// Runs agents. Cheap to clone; clones share the concurrency limits.
#[derive(Clone)]
pub struct Runtime {
    provider: Arc<dyn Provider>,
    tools: Toolbox,
    prices: Prices,
    retry: Retry,
    model_calls: Arc<Semaphore>,
}

impl Runtime {
    /// A runtime allowing 64 simultaneous model calls.
    pub fn new(provider: impl Provider) -> Self {
        Self {
            provider: Arc::new(provider),
            tools: Toolbox::new(),
            prices: Prices::claude(),
            retry: Retry::default(),
            model_calls: Arc::new(Semaphore::new(64)),
        }
    }

    /// Sets the tools.
    pub fn tools(mut self, tools: Toolbox) -> Self {
        self.tools = tools;
        self
    }

    /// Sets the prices.
    pub fn prices(mut self, prices: Prices) -> Self {
        self.prices = prices;
        self
    }

    /// Sets the retry policy.
    pub fn retry(mut self, retry: Retry) -> Self {
        self.retry = retry;
        self
    }

    /// Limits simultaneous model calls across all runs.
    pub fn max_model_calls(mut self, n: usize) -> Self {
        self.model_calls = Arc::new(Semaphore::new(n.max(1)));
        self
    }

    /// Runs `agent` on `input`, or continues the run in `journal`.
    ///
    /// Dropping the future is safe at any point; it is equivalent to a crash.
    pub async fn run(
        &self,
        agent: &Agent,
        input: &str,
        journal: impl Journal,
    ) -> Result<Report, Error> {
        let span = info_span!("run", model = %agent.model);
        self.drive(agent, input, journal).instrument(span).await
    }

    async fn drive(
        &self,
        agent: &Agent,
        input: &str,
        mut journal: impl Journal,
    ) -> Result<Report, Error> {
        if agent.limits.max_cost.is_some() && self.prices.get(&agent.model).is_none() {
            return Err(Error::UnknownPrice(agent.model.clone()));
        }
        let deadline = Instant::now() + agent.limits.run_timeout;
        let history = journal.load().await.map_err(Error::Journal)?;
        let mut run = if history.is_empty() {
            let started = Event::Started {
                version: VERSION,
                agent: agent.clone(),
                tools: self.tools.specs(),
                input: input.into(),
            };
            let state = State::start(&started).map_err(Error::InvalidJournal)?;
            let started = [Record::now(started)];
            journal.append(&started).await.map_err(Error::Journal)?;
            Run { state, journal }
        } else {
            let state = fold(&history).map_err(Error::InvalidJournal)?;
            if state.agent != *agent {
                return Err(Error::Mismatch("agent"));
            }
            if state.input != input {
                return Err(Error::Mismatch("input"));
            }
            if state.outcome.is_none() && state.tools != self.tools.specs() {
                return Err(Error::Mismatch("set of tools"));
            }
            info!(events = history.len(), turns = state.turns, "resuming");
            Run { state, journal }
        };
        let timed_out = || Outcome::Stopped {
            reason: Stop::Timeout,
        };
        loop {
            match run.state.next() {
                Step::Done(outcome) => {
                    info!(
                        ?outcome,
                        turns = run.state.turns,
                        tokens = run.state.usage.total(),
                        cost = run.state.cost.map(Cost::as_usd),
                        "finished"
                    );
                    return Ok(Report::new(run.state, outcome));
                }
                Step::Finish(outcome) => run.record(vec![Event::Finished { outcome }]).await?,
                Step::CallModel(request) => {
                    let span = info_span!("model_call", turn = run.state.turns + 1);
                    let call = self.call_model(&request, &run.state.agent).instrument(span);
                    // Only the call is subject to the deadline, never an
                    // append: cancelling one could reorder the journal.
                    let event = match timeout_at(deadline, call).await {
                        Ok(reply) => reply?,
                        Err(_) => Event::Finished {
                            outcome: timed_out(),
                        },
                    };
                    run.record(vec![event]).await?;
                }
                Step::RunTools(open) => {
                    if !self.run_tools(&mut run, &open, deadline).await? {
                        let outcome = timed_out();
                        run.record(vec![Event::Finished { outcome }]).await?;
                    }
                }
            }
        }
    }

    async fn call_model(&self, request: &Request, agent: &Agent) -> Result<Event, Error> {
        let start = Instant::now();
        let mut attempt = 1;
        loop {
            let result = {
                // Closed semaphores never happen: we keep a reference.
                let _permit = self.model_calls.acquire().await;
                let call = AssertUnwindSafe(self.provider.complete(request)).catch_unwind();
                match timeout(agent.limits.model_timeout, call).await {
                    Ok(Ok(r)) => r,
                    Ok(Err(_)) => Err(ProviderError::permanent("provider panicked")),
                    Err(_) => Err(ProviderError::transient("model call timed out")),
                }
            };
            let error = match result {
                Ok(response) => return Ok(self.replied(request, response, attempt, start)),
                Err(e) => e,
            };
            if !error.retryable || attempt >= self.retry.attempts {
                warn!(attempt, %error, "model call failed");
                return Err(Error::Provider(error));
            }
            let delay = error.retry_after.unwrap_or_else(|| self.backoff(attempt));
            warn!(attempt, %error, delay_ms = delay.as_millis() as u64, "retrying model call");
            tokio::time::sleep(delay).await;
            attempt += 1;
        }
    }

    fn replied(&self, request: &Request, r: Response, attempts: u32, start: Instant) -> Event {
        let cost = self.prices.get(&request.model).map(|p| p.of(&r.usage));
        let ms = start.elapsed().as_millis() as u64;
        info!(
            stop = ?r.stop,
            input_tokens = r.usage.input,
            output_tokens = r.usage.output,
            cache_read_tokens = r.usage.cache_read,
            cost = cost.map(Cost::as_usd),
            attempts,
            ms,
            "model replied"
        );
        Event::ModelReplied {
            request: fingerprint(request),
            response: r,
            cost,
            attempts,
            ms,
        }
    }

    /// Between half and all of `base * 2^(attempt - 1)`, so that clients that
    /// failed together do not retry together.
    fn backoff(&self, attempt: u32) -> Duration {
        let factor = 1u32 << (attempt - 1).min(20);
        let full = self.retry.base.saturating_mul(factor).min(self.retry.max);
        let random = RandomState::new().hash_one(attempt) as f64 / u64::MAX as f64;
        full.mul_f64(0.5 + random / 2.0)
    }

    /// Runs the open calls. Returns false if the deadline passed.
    async fn run_tools<J: Journal>(
        &self,
        run: &mut Run<J>,
        open: &[usize],
        deadline: Instant,
    ) -> Result<bool, Error> {
        let mut start = Vec::new();
        for &i in open {
            let c = &run.state.calls[i];
            let retry =
                self.tools.get(&c.name).map(|t| t.on_interrupt()) == Some(OnInterrupt::Retry);
            if c.state == CallState::Started && !retry {
                warn!(tool = %c.name, "interrupted by an earlier crash; not repeating");
                let output = ToolOutput::error(
                    "The system restarted while this call was running. It may or may not have \
                     taken effect. Check before trying again.",
                );
                let call = i;
                run.record(vec![Event::ToolFinished {
                    call,
                    output,
                    ms: 0,
                }])
                .await?;
            } else {
                start.push(i);
            }
        }
        if start.is_empty() {
            return Ok(true);
        }
        run.record(vec![Event::ToolsStarted {
            calls: start.clone(),
        }])
        .await?;
        let limits = run.state.agent.limits.clone();
        let calls: Vec<_> = start
            .into_iter()
            .map(|i| {
                let c = &run.state.calls[i];
                let span = info_span!("tool_call", tool = %c.name, id = %c.id);
                let (name, input) = (c.name.clone(), c.input.clone());
                self.run_tool(i, name, input, &limits).instrument(span)
            })
            .collect();
        let mut done = futures::stream::iter(calls).buffer_unordered(limits.parallel_tools.max(1));
        loop {
            match timeout_at(deadline, done.next()).await {
                Ok(Some(event)) => run.record(vec![event]).await?,
                Ok(None) => return Ok(true),
                Err(_) => return Ok(false),
            }
        }
    }

    async fn run_tool(
        &self,
        call: usize,
        name: String,
        input: serde_json::Value,
        limits: &Limits,
    ) -> Event {
        let start = Instant::now();
        let mut output = match self.tools.get(&name) {
            None => ToolOutput::error(format!("There is no tool named {name:?}.")),
            Some(tool) => {
                let work = AssertUnwindSafe(tool.call(input)).catch_unwind();
                match timeout(limits.tool_timeout, work).await {
                    Ok(Ok(Ok(content))) => ToolOutput {
                        content,
                        is_error: false,
                    },
                    Ok(Ok(Err(e))) => ToolOutput::error(e),
                    Ok(Err(_)) => ToolOutput::error("The tool crashed."),
                    Err(_) => ToolOutput::error(format!(
                        "Timed out after {:?}. It may have partly taken effect.",
                        limits.tool_timeout
                    )),
                }
            }
        };
        shorten(&mut output.content, limits.max_tool_output);
        let ms = start.elapsed().as_millis() as u64;
        info!(
            is_error = output.is_error,
            bytes = output.content.len(),
            ms,
            "tool finished"
        );
        Event::ToolFinished { call, output, ms }
    }
}

/// Cuts `s` to about `max` bytes and says so.
fn shorten(s: &mut String, max: usize) {
    if s.len() <= max {
        return;
    }
    let full = s.len();
    s.truncate(s.floor_char_boundary(max));
    s.push_str(&format!(
        "\n[Output cut: showing {} of {full} bytes.]",
        s.len()
    ));
}

pub(crate) fn fold(history: &[Record]) -> Result<State, String> {
    let (first, rest) = history.split_first().ok_or("the journal is empty")?;
    let mut state = State::start(&first.event)?;
    for (i, r) in rest.iter().enumerate() {
        let at = |e| format!("event {}: {e}", i + 2);
        state.apply(&r.event).map_err(at)?;
    }
    Ok(state)
}

struct Run<J> {
    state: State,
    journal: J,
}

impl<J: Journal> Run<J> {
    /// Stores events, then acts on them. Never the other way round.
    async fn record(&mut self, events: Vec<Event>) -> Result<(), Error> {
        let records: Vec<_> = events.into_iter().map(Record::now).collect();
        self.journal
            .append(&records)
            .await
            .map_err(Error::Journal)?;
        for r in &records {
            debug!(event = ?r.event, "recorded");
            self.state.apply(&r.event).map_err(Error::InvalidJournal)?;
        }
        Ok(())
    }
}
