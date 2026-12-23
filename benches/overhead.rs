//! What the runtime itself costs, using a mock model that answers instantly
//! or after a fixed delay. Set `BENCH_DIR` to choose the disk for journals.
#![allow(missing_docs)]

use agent_runtime::*;
use serde_json::{json, Value};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

const TURNS: usize = 10;

/// Nine tool calls, then an answer.
fn runtime(latency_ms: u64) -> Runtime {
    let model = MockProvider::new(|r| {
        Ok(if r.messages.len() < 2 * TURNS - 1 {
            Response::tools([("id", "echo", json!({ "text": "x".repeat(200) }))])
        } else {
            Response::text("done")
        }
        .with_usage(1000, 100))
    });
    let echo = |v: Value| async move { Ok(v["text"].as_str().unwrap_or("").to_owned()) };
    let echo = FnTool::new("echo", "", json!({"type": "object"}), echo);
    Runtime::new(model.latency(Duration::from_millis(latency_ms)))
        .tools(Toolbox::new().with(echo))
        .max_model_calls(usize::MAX >> 4)
}

async fn many(rt: &Runtime, runs: usize, dir: Option<PathBuf>) -> Duration {
    let start = Instant::now();
    let mut set = tokio::task::JoinSet::new();
    for i in 0..runs {
        let (rt, dir) = (rt.clone(), dir.clone());
        set.spawn(async move {
            let agent = Agent::new("mock", "You are a benchmark.");
            let r = match dir {
                Some(d) => {
                    let j = FileJournal::open(d.join(format!("{i}.jsonl"))).unwrap();
                    rt.run(&agent, "go", j).await
                }
                None => rt.run(&agent, "go", MemoryJournal::new()).await,
            };
            assert_eq!(r.unwrap().turns as usize, TURNS);
        });
    }
    while let Some(r) = set.join_next().await {
        r.unwrap();
    }
    start.elapsed()
}

#[tokio::main]
async fn main() {
    let base = std::env::var_os("BENCH_DIR").map_or_else(std::env::temp_dir, PathBuf::from);
    println!(
        "Each run has {TURNS} model calls and {} tool calls.\n",
        TURNS - 1
    );
    println!(
        "| Scenario | Runs | Total time | Runs/s | Time per turn |\n|---|---:|---:|---:|---:|"
    );
    let row = |name: &str, runs: usize, t: Duration, parallel: usize| {
        let turn = t.as_secs_f64() * 1e6 * parallel as f64 / (runs * TURNS) as f64;
        let rate = runs as f64 / t.as_secs_f64();
        println!("| {name} | {runs} | {t:.2?} | {rate:.0} | {turn:.0} µs |");
    };
    let instant = runtime(0);
    let start = Instant::now();
    for _ in 0..2000 {
        many(&instant, 1, None).await;
    }
    row("One at a time, in memory", 2000, start.elapsed(), 1);
    let start = Instant::now();
    for _ in 0..100 {
        let dir = tempfile::tempdir_in(&base).unwrap();
        many(&instant, 1, Some(dir.path().into())).await;
    }
    row("One at a time, synced to disk", 100, start.elapsed(), 1);

    // The model alone takes 10 × 200 ms, so 2 s is the best possible.
    let slow = runtime(200);
    for runs in [100, 1000, 10_000] {
        let t = many(&slow, runs, None).await;
        row("All at once, 200 ms model, in memory", runs, t, runs);
    }
    for runs in [100, 1000] {
        let dir = tempfile::tempdir_in(&base).unwrap();
        let t = many(&slow, runs, Some(dir.path().into())).await;
        row("All at once, 200 ms model, synced to disk", runs, t, runs);
    }
}
