//! The evaluation pipeline.
#![allow(missing_docs)]

use agent_runtime::{eval::*, *};
use std::sync::{
    atomic::{AtomicU32, Ordering::SeqCst},
    Arc,
};

fn echo(calls: Arc<AtomicU32>) -> Runtime {
    Runtime::new(MockProvider::new(move |r| {
        calls.fetch_add(1, SeqCst);
        match r.messages[0].text().as_str() {
            "down" => Err(ProviderError::permanent("down")),
            t => Ok(Response::text(t).with_usage(10, 1)),
        }
    }))
}

fn suite(cases: Vec<Case>) -> Suite {
    Suite::new(Agent::new("mock", ""), cases)
}

#[tokio::test]
async fn passes_failures_and_errors_are_kept_apart() {
    let s = suite(vec![
        Case::contains("good", "hello", "ell"),
        Case::contains("bad", "hello", "xyz"),
        Case::contains("broken", "down", ""),
        Case::check("grader-panics", "hello", |_| panic!("oops")),
    ]);
    let r = s.run(&echo(Default::default())).await.unwrap();
    let rate = |i: usize| (r.cases[i].rate().passed, r.cases[i].rate().judged);
    assert_eq!(
        [rate(0), rate(1), rate(2), rate(3)],
        [(5, 5), (0, 5), (0, 0), (0, 0)]
    );
    assert_eq!((r.rate().passed, r.rate().judged), (5, 10));
    assert_eq!(r.usage.total(), 10 * 11);
    assert_eq!(r.cost, None, "the mock has no price");
    assert!(r.to_markdown().contains("| bad | 0/5 = 0%"));
    let json = serde_json::to_string(&r).unwrap();
    assert_eq!(serde_json::from_str::<EvalReport>(&json).unwrap(), r);
}

#[tokio::test]
async fn an_interrupted_evaluation_does_not_repeat_finished_runs() {
    let dir = tempfile::tempdir().unwrap();
    let calls = Arc::new(AtomicU32::new(0));
    let mut s = suite(vec![Case::contains("a", "x", "x")]);
    s.journals = Some(dir.path().join("journals"));
    s.trials = 3;
    s.run(&echo(calls.clone())).await.unwrap();
    s.trials = 10;
    let r = s.run(&echo(calls.clone())).await.unwrap();
    assert_eq!((calls.load(SeqCst), r.rate().passed), (10, 10));
}

#[tokio::test]
async fn unusable_case_names_are_rejected() {
    for names in [&["a", "a"][..], &["../x"], &[""]] {
        let cases = names.iter().map(|n| Case::contains(*n, "", "")).collect();
        assert!(suite(cases).run(&echo(Default::default())).await.is_err());
    }
}

#[test]
fn only_clear_drops_count_as_regressions() {
    let report = |passed: usize| EvalReport {
        model: String::new(),
        cases: vec![CaseResult {
            name: "c".into(),
            verdicts: (0..20)
                .map(|i| {
                    if i < passed {
                        Verdict::Pass
                    } else {
                        Verdict::Fail(String::new())
                    }
                })
                .collect(),
        }],
        usage: Usage::default(),
        cost: None,
        p50_ms: 0,
        p95_ms: 0,
    };
    assert_eq!(report(8).regressions(&report(19)).len(), 1);
    assert!(report(16).regressions(&report(19)).is_empty());
    assert!(report(20).regressions(&report(19)).is_empty());
}

#[test]
fn intervals_match_published_values() {
    let near = |a: f64, b: f64| (a - b).abs() < 0.001;
    let r = Rate::new(8, 10);
    assert!(near(r.low, 0.490) && near(r.high, 0.943), "{r:?}");
    let r = Rate::new(0, 10);
    assert!(near(r.low, 0.0) && near(r.high, 0.278), "{r:?}");
}
