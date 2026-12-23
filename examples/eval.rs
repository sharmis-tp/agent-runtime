//! Compares two versions of an agent. Needs no API key.

use agent_runtime::{eval::*, *};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

/// A stand-in for a model that gets a fixed share of answers wrong.
fn model(wrong_in_ten: u32) -> Runtime {
    let n = AtomicU32::new(0);
    Runtime::new(MockProvider::new(move |r| {
        let wrong = n.fetch_add(3, Relaxed) % 10 < wrong_in_ten;
        let question = r.messages[0].text();
        let answer = match question.as_str() {
            _ if wrong => "I am not sure.",
            "Capital of France?" => "Paris",
            _ => "42",
        };
        Ok(Response::text(answer).with_usage(200, 20))
    }))
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cases = vec![
        Case::contains("capital", "Capital of France?", "Paris"),
        Case::contains("arithmetic", "What is 6 × 7?", "42"),
    ];
    let mut suite = Suite::new(Agent::new("mock", "Answer briefly."), cases);
    suite.trials = 40;
    let before = suite.run(&model(1)).await?;
    let after = suite.run(&model(6)).await?;
    println!(
        "Before\n\n{}\nAfter\n\n{}",
        before.to_markdown(),
        after.to_markdown()
    );
    for c in after.regressions(&before) {
        println!("REGRESSION in {}: {}", c.name, c.rate());
    }
    Ok(())
}
