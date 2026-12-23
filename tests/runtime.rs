//! Behaviour of single runs. Time is simulated, so waits cost nothing.
#![allow(missing_docs)]

use agent_runtime::*;
use serde_json::{json, Value};
use std::{
    sync::{
        atomic::{AtomicU32, AtomicUsize, Ordering::SeqCst},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::time::{sleep, Instant};

fn agent() -> Agent {
    Agent::new("mock", "Be helpful.")
}

/// Asks for `calls` once, then answers with the results joined by `|`.
fn asks_once(calls: Vec<(&'static str, &'static str, Value)>) -> MockProvider {
    MockProvider::new(move |r| {
        let last = r.messages.last().unwrap();
        let results: Vec<_> = (last.content.iter())
            .filter_map(|b| match b {
                Block::ToolResult {
                    content, is_error, ..
                } => Some(format!("{}{content}", if *is_error { "!" } else { "" })),
                _ => None,
            })
            .collect();
        Ok(if results.is_empty() {
            Response::tools(calls.clone()).with_usage(100, 10)
        } else {
            Response::text(results.join("|")).with_usage(200, 20)
        })
    })
}

fn tool<F, Fut>(name: &str, f: F) -> FnTool<Value, F>
where
    F: Fn(Value) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = Result<String, String>> + Send + 'static,
{
    FnTool::new(name, "", json!({"type": "object"}), f)
}

async fn run(rt: &Runtime, a: &Agent) -> Report {
    let j = MemoryJournal::new();
    let report = rt.run(a, "go", j.clone()).await.unwrap();
    // Every run in this file must also replay to the same result.
    assert_eq!(replay(&j.records()).unwrap(), Some(report.clone()));
    report
}

fn stopped(r: &Report) -> &Stop {
    match &r.outcome {
        Outcome::Stopped { reason } => reason,
        o => panic!("not stopped: {o:?}"),
    }
}

#[tokio::test(start_paused = true)]
async fn tools_run_in_parallel_and_answer_in_order() {
    let wait = tool("wait", |v| async move {
        sleep(Duration::from_secs(v["s"].as_u64().unwrap())).await;
        Ok(v["s"].to_string())
    });
    let calls = [("a", 3), ("b", 1), ("c", 2)].map(|(id, s)| (id, "wait", json!({ "s": s })));
    let rt = Runtime::new(asks_once(calls.to_vec())).tools(Toolbox::new().with(wait));
    let start = Instant::now();
    let r = run(&rt, &agent()).await;
    assert_eq!(r.answer(), Some("3|1|2"));
    assert_eq!(start.elapsed().as_secs(), 3);
    assert_eq!((r.turns, r.tool_calls), (2, 3));
    assert_eq!((r.usage.input, r.usage.output), (300, 30));
}

#[tokio::test(start_paused = true)]
async fn tool_parallelism_is_bounded() {
    let (now, peak) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let (n, p) = (now.clone(), peak.clone());
    let t = tool("t", move |_| {
        let (n, p) = (n.clone(), p.clone());
        async move {
            p.fetch_max(n.fetch_add(1, SeqCst) + 1, SeqCst);
            sleep(Duration::from_secs(1)).await;
            n.fetch_sub(1, SeqCst);
            Ok(String::new())
        }
    });
    let mut a = agent();
    a.limits.parallel_tools = 2;
    let rt = Runtime::new(asks_once(vec![("x", "t", json!({})); 7])).tools(Toolbox::new().with(t));
    run(&rt, &a).await;
    assert_eq!(peak.load(SeqCst), 2);
}

#[tokio::test(start_paused = true)]
async fn tool_failures_go_to_the_model_not_the_caller() {
    #[derive(serde::Deserialize)]
    struct Typed {
        _n: i64,
    }
    let tools = Toolbox::new()
        .with(tool("fails", |_| async { Err("no disk".into()) }))
        .with(tool("panics", |_| async { panic!("boom") }))
        .with(tool("hangs", |_| std::future::pending()))
        .with(FnTool::new("typed", "", json!({}), |_: Typed| async {
            Ok("".into())
        }))
        .with(tool("long", |_| async { Ok("é".repeat(100_000)) }));
    let calls = ["fails", "panics", "hangs", "typed", "long", "missing"];
    let rt = Runtime::new(asks_once(
        calls.map(|n| (n, n, json!({"_n": "x"}))).to_vec(),
    ))
    .tools(tools);
    let r = run(&rt, &agent()).await;
    let out: Vec<_> = r.answer().unwrap().split('|').collect();
    assert_eq!(out[0], "!no disk");
    assert_eq!(out[1], "!The tool crashed.");
    assert!(out[2].starts_with("!Timed out after 120s"));
    assert!(out[3].starts_with("!invalid arguments"));
    assert!(out[4].ends_with("[Output cut: showing 100000 of 200000 bytes.]"));
    assert!(out[5].starts_with("!There is no tool"));
}

#[tokio::test(start_paused = true)]
async fn every_limit_stops_the_run() {
    let forever = || {
        MockProvider::new(|_| Ok(Response::tools([("x", "t", json!({}))]).with_usage(1000, 100)))
            .latency(Duration::from_secs(1))
    };
    let price = Price {
        input: 1.0,
        output: 10.0,
        cache_read: 0.0,
        cache_write: 0.0,
    };
    let rt = Runtime::new(forever())
        .prices(Prices::none().with("mock", price))
        .tools(Toolbox::new().with(tool("t", |_| async { Ok("".into()) })));
    let with = |f: fn(&mut Limits)| {
        let mut a = agent();
        f(&mut a.limits);
        a
    };
    let r = run(&rt, &with(|l| l.max_turns = 3)).await;
    assert_eq!((stopped(&r), r.turns), (&Stop::MaxTurns, 3));
    // 1100 tokens a turn; checked before each call.
    let r = run(&rt, &with(|l| l.max_total_tokens = Some(2200))).await;
    assert_eq!((stopped(&r), r.turns), (&Stop::TokenBudget, 2));
    // $0.002 a turn.
    let r = run(&rt, &with(|l| l.max_cost = Some(Cost::from_usd(0.009)))).await;
    assert_eq!((stopped(&r), r.turns), (&Stop::CostBudget, 5));
    assert_eq!(r.cost, Some(Cost::from_usd(0.01)));
    let r = run(&rt, &with(|l| l.run_timeout = Duration::from_millis(4500))).await;
    assert_eq!((stopped(&r), r.turns), (&Stop::Timeout, 4));

    let unpriced = Runtime::new(forever()).prices(Prices::none());
    let a = with(|l| l.max_cost = Some(Cost(1)));
    let e = unpriced.run(&a, "go", MemoryJournal::new()).await;
    assert!(matches!(e, Err(Error::UnknownPrice(_))));
}

#[tokio::test(start_paused = true)]
async fn the_run_deadline_interrupts_tools() {
    let rt = Runtime::new(asks_once(vec![("a", "t", json!({}))]))
        .tools(Toolbox::new().with(tool("t", |_| std::future::pending())));
    let mut a = agent();
    a.limits.run_timeout = Duration::from_secs(5);
    let start = Instant::now();
    assert_eq!(stopped(&run(&rt, &a).await), &Stop::Timeout);
    assert_eq!(start.elapsed().as_secs(), 5);
}

#[tokio::test(start_paused = true)]
async fn replies_cut_short_never_run_tools() {
    let ran = Arc::new(AtomicU32::new(0));
    let r2 = ran.clone();
    let t = tool("t", move |_| {
        r2.fetch_add(1, SeqCst);
        async { Ok("".into()) }
    });
    let tools = Toolbox::new().with(t);
    for (stop, want) in [
        (StopReason::MaxTokens, Stop::MaxTokens),
        (StopReason::Refusal, Stop::Refusal),
        (StopReason::Other("odd".into()), Stop::Other("odd".into())),
    ] {
        let model = MockProvider::new(move |_| {
            Ok(Response {
                stop: stop.clone(),
                ..Response::tools([("x", "t", json!({}))])
            })
        });
        let r = run(&Runtime::new(model).tools(tools.clone()), &agent()).await;
        assert_eq!(stopped(&r), &want);
    }
    assert_eq!(ran.load(SeqCst), 0);
}

/// Fails `n` times, noting when each attempt was made.
fn flaky(n: usize, e: ProviderError) -> (MockProvider, Arc<Mutex<Vec<Instant>>>) {
    let times = Arc::new(Mutex::new(Vec::new()));
    let t = times.clone();
    let p = MockProvider::new(move |_| {
        let mut t = t.lock().unwrap();
        t.push(Instant::now());
        if t.len() <= n {
            Err(e.clone())
        } else {
            Ok(Response::text("ok"))
        }
    });
    (p, times)
}

#[tokio::test(start_paused = true)]
async fn transient_failures_are_retried_with_growing_delays() {
    let (p, times) = flaky(4, ProviderError::transient("busy"));
    assert_eq!(run(&Runtime::new(p), &agent()).await.answer(), Some("ok"));
    let t = times.lock().unwrap().clone();
    for (i, w) in t.windows(2).enumerate() {
        let (gap, full) = ((w[1] - w[0]).as_secs_f64(), f64::from(1 << i));
        assert!(gap >= full * 0.49 && gap <= full * 1.01, "{i}: {gap}");
    }

    let asked = ProviderError {
        retry_after: Some(Duration::from_secs(33)),
        ..ProviderError::transient("rate limited")
    };
    let (p, times) = flaky(1, asked);
    run(&Runtime::new(p), &agent()).await;
    let t = times.lock().unwrap().clone();
    assert_eq!((t[1] - t[0]).as_secs(), 33);
}

#[tokio::test(start_paused = true)]
async fn hopeless_failures_are_not_retried_and_the_run_can_continue() {
    let (p, times) = flaky(1, ProviderError::permanent("bad key"));
    let rt = Runtime::new(p);
    let j = MemoryJournal::new();
    let e = rt.run(&agent(), "go", j.clone()).await;
    assert!(matches!(e, Err(Error::Provider(_))));
    assert_eq!(times.lock().unwrap().len(), 1);
    let r = rt.run(&agent(), "go", j).await.unwrap();
    assert_eq!(r.answer(), Some("ok"));
}

#[tokio::test(start_paused = true)]
async fn a_hanging_model_call_times_out_and_is_retried() {
    let first = Arc::new(AtomicU32::new(0));
    struct Hang(Arc<AtomicU32>);
    #[async_trait::async_trait]
    impl Provider for Hang {
        async fn complete(&self, _: &Request) -> Result<Response, ProviderError> {
            if self.0.fetch_add(1, SeqCst) == 0 {
                std::future::pending::<()>().await;
            }
            Ok(Response::text("ok"))
        }
    }
    let r = run(&Runtime::new(Hang(first.clone())), &agent()).await;
    assert_eq!((r.answer(), first.load(SeqCst)), (Some("ok"), 2));
}

#[tokio::test(start_paused = true)]
async fn model_calls_are_limited_across_runs() {
    let (now, peak) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    struct Counting(Arc<AtomicUsize>, Arc<AtomicUsize>);
    #[async_trait::async_trait]
    impl Provider for Counting {
        async fn complete(&self, _: &Request) -> Result<Response, ProviderError> {
            self.1.fetch_max(self.0.fetch_add(1, SeqCst) + 1, SeqCst);
            sleep(Duration::from_secs(1)).await;
            self.0.fetch_sub(1, SeqCst);
            Ok(Response::text("ok"))
        }
    }
    let rt = Runtime::new(Counting(now, peak.clone())).max_model_calls(3);
    let a = agent();
    futures::future::join_all((0..20).map(|_| run(&rt, &a))).await;
    assert_eq!(peak.load(SeqCst), 3);
}
