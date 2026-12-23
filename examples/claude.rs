//! A real agent with one tool. **Calls the API and costs money.**
//!
//! `cargo run --features claude --example claude -- "How many lines of Rust are here?"`

use agent_runtime::{claude::Claude, *};
use serde_json::json;

#[derive(serde::Deserialize)]
struct Dir {
    path: String,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt::init();
    let task = std::env::args().nth(1);
    let task = task.unwrap_or("What files are in the src directory?".into());
    let schema = json!({
        "type": "object",
        "properties": { "path": { "type": "string", "description": "A relative path" } },
        "required": ["path"],
    });
    let list = FnTool::new(
        "list_files",
        "List a directory with file sizes",
        schema,
        |d: Dir| async move {
            let entries = std::fs::read_dir(&d.path).map_err(|e| e.to_string())?;
            let line = |e: std::fs::DirEntry| {
                let size = e.metadata().map_or(0, |m| m.len());
                format!("{} ({size} bytes)", e.file_name().to_string_lossy())
            };
            Ok(entries.flatten().map(line).collect::<Vec<_>>().join("\n"))
        },
    )
    .repeatable();

    let mut agent = Agent::new(
        "claude-opus-5-6",
        "Answer questions about the current directory.",
    );
    agent.limits.max_turns = 10;
    agent.limits.max_cost = Some(Cost::from_usd(0.25));
    let runtime = Runtime::new(Claude::from_env()?).tools(Toolbox::new().with(list));
    let report = runtime.run(&agent, &task, MemoryJournal::new()).await?;
    println!("{:?}", report.outcome);
    println!(
        "{} tokens, {}",
        report.usage.total(),
        report.cost.unwrap_or_default()
    );
    Ok(())
}
