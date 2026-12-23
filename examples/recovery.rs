//! Kills a run half-way, resumes it, then replays it. Needs no API key.
//!
//! Try `RUST_LOG=info cargo run --example recovery` to see the trace.

use agent_runtime::*;
use serde_json::json;
use std::time::Duration;

#[derive(serde::Deserialize)]
struct Order {
    item: String,
}

fn runtime() -> Runtime {
    // A stand-in for a model: look up the stock, order, then answer.
    let model = MockProvider::new(|r| {
        Ok(match r.messages.len() {
            1 => Response::tools([("1", "stock", json!({ "item": "tea" }))]),
            3 => Response::tools([("2", "order", json!({ "item": "tea" }))]),
            _ => Response::text(format!("Done: {:?}", r.messages[4].content[0])),
        }
        .with_usage(500, 50))
    });
    let schema = json!({
        "type": "object",
        "properties": { "item": { "type": "string" } },
        "required": ["item"],
    });
    let stock = FnTool::new(
        "stock",
        "Check stock",
        schema.clone(),
        |o: Order| async move {
            println!("    [stock] checking {}", o.item);
            Ok("3 left".into())
        },
    )
    .repeatable();
    let order = FnTool::new("order", "Place an order", schema, |o: Order| async move {
        println!("    [order] ordering {}", o.item);
        tokio::time::sleep(Duration::from_secs(1)).await;
        Ok("order placed".into())
    });
    Runtime::new(model).tools(Toolbox::new().with(stock).with(order))
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt::init();
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("run.jsonl");
    let agent = Agent::new("mock", "You run a shop.");

    println!("First attempt, killed while the order is being placed:");
    let (rt, a, p) = (runtime(), agent.clone(), path.clone());
    let run = tokio::spawn(async move {
        rt.run(&a, "Order tea", FileJournal::open(p)?)
            .await
            .map_err(std::io::Error::other)
    });
    tokio::time::sleep(Duration::from_millis(500)).await;
    run.abort();
    let _ = run.await;

    println!("Second attempt. The order is not placed twice; the model is told it is uncertain:");
    let journal = FileJournal::open(&path)?;
    let report = runtime().run(&agent, "Order tea", journal).await?;
    println!("    {}", report.answer().unwrap_or("no answer"));

    replay(&FileJournal::read(&path)?)?;
    println!("Replay agrees with every recorded decision.");
    Ok(())
}
