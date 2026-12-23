//! What a run records about itself.

use crate::{Agent, Cost, Response, ToolOutput, ToolSpec};
use serde::{Deserialize, Serialize};

/// Version of the event format.
pub(crate) const VERSION: u32 = 1;

/// One fact about a run. The sequence of these *is* the run's state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    /// The run began.
    Started {
        /// Event format version.
        version: u32,
        /// Its configuration.
        agent: Agent,
        /// The tools on offer.
        tools: Vec<ToolSpec>,
        /// The task.
        input: String,
    },
    /// The model replied.
    ModelReplied {
        /// Hash of the request, checked on replay.
        request: String,
        /// The reply.
        response: Response,
        /// Its cost, if the model's price is known.
        cost: Option<Cost>,
        /// Attempts made, including the successful one.
        attempts: u32,
        /// Time taken, including retries.
        ms: u64,
    },
    /// These calls, by position in the last reply, are about to run. Written
    /// first, so that a crash leaves evidence that they may have.
    ToolsStarted {
        /// Positions.
        calls: Vec<usize>,
    },
    /// A call finished.
    ToolFinished {
        /// Position of the call.
        call: usize,
        /// What it produced.
        output: ToolOutput,
        /// Time taken.
        ms: u64,
    },
    /// The run ended.
    Finished {
        /// How.
        outcome: Outcome,
    },
}

/// An [`Event`] and when it happened.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Record {
    /// Milliseconds since the Unix epoch.
    pub at: u64,
    /// The event.
    #[serde(flatten)]
    pub event: Event,
}

impl Record {
    pub(crate) fn now(event: Event) -> Self {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        Self {
            at: now.map_or(0, |d| d.as_millis() as u64),
            event,
        }
    }
}

/// How a run ended. All of these are final: running again changes nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Outcome {
    /// The model gave a final answer.
    Completed {
        /// The answer.
        text: String,
    },
    /// The run was cut short.
    Stopped {
        /// Why.
        reason: Stop,
    },
}

/// Why a run was cut short.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stop {
    /// It used all its turns.
    MaxTurns,
    /// It used all its tokens.
    TokenBudget,
    /// It spent all its money.
    CostBudget,
    /// It ran out of time.
    Timeout,
    /// One reply hit the output limit.
    MaxTokens,
    /// The model declined.
    Refusal,
    /// The provider stopped for another reason.
    Other(String),
}
