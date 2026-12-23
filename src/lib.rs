//! A crash-safe, replayable runtime for LLM agents.
//!
//! Every reply and tool result is written to a journal before it is acted on.
//! That one record gives recovery after a crash, deterministic replay, and an
//! exact account of tokens and money.
//!
//! ```
//! use agent_runtime::{Agent, Block, FnTool, MemoryJournal, MockProvider, Response, Runtime, Toolbox};
//! use serde_json::json;
//!
//! #[derive(serde::Deserialize)]
//! struct Add { a: i64, b: i64 }
//!
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() -> Result<(), agent_runtime::Error> {
//! let schema = json!({
//!     "type": "object",
//!     "properties": { "a": { "type": "integer" }, "b": { "type": "integer" } },
//!     "required": ["a", "b"],
//! });
//! let add = FnTool::new("add", "Add two numbers", schema, |i: Add| async move {
//!     Ok((i.a + i.b).to_string())
//! });
//!
//! // A stand-in for a model: ask for the tool, then repeat its answer.
//! let model = MockProvider::new(|request| {
//!     Ok(match &request.messages.last().unwrap().content[0] {
//!         Block::ToolResult { content, .. } => Response::text(format!("It is {content}.")),
//!         _ => Response::tools([("call-1", "add", json!({ "a": 2, "b": 3 }))]),
//!     })
//! });
//!
//! let runtime = Runtime::new(model).tools(Toolbox::new().with(add));
//! let agent = Agent::new("mock", "You are a calculator.");
//! let report = runtime.run(&agent, "What is 2 + 3?", MemoryJournal::new()).await?;
//! assert_eq!(report.answer(), Some("It is 5."));
//! # Ok(())
//! # }
//! ```

#[cfg(feature = "claude")]
pub mod claude;
mod cost;
pub mod eval;
mod event;
mod journal;
mod provider;
mod replay;
mod runtime;
mod state;
mod tool;
mod types;

pub use cost::{Cost, Price, Prices};
pub use event::{Event, Outcome, Record, Stop};
pub use journal::{FileJournal, Journal, MemoryJournal};
pub use provider::{MockProvider, Provider, ProviderError};
pub use replay::{replay, Divergence};
pub use runtime::{Agent, Error, Limits, Report, Retry, Runtime};
pub use tool::{FnTool, OnInterrupt, Tool, ToolOutput, Toolbox};
pub use types::{Block, Message, Request, Response, Role, StopReason, ToolSpec, Usage};
