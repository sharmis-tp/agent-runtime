//! Re-deciding a recorded run without calling any model or tool.

use crate::{
    event::{Event, Outcome, Stop},
    state::{fingerprint, State, Step},
    Record, Report,
};
use std::fmt;

/// Where a replay stopped agreeing with the recording.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Divergence {
    /// Which event, counting from 1.
    pub event: usize,
    /// What was different.
    pub detail: String,
}

impl fmt::Display for Divergence {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "event {}: {}", self.event, self.detail)
    }
}

impl std::error::Error for Divergence {}

/// Checks that this version of the runtime, given the recorded replies and
/// tool results, makes exactly the decisions in the recording.
///
/// Returns `None` in place of a report if the recording is unfinished. Keep
/// journals from real runs as test fixtures to catch changes in behaviour.
pub fn replay(records: &[Record]) -> Result<Option<Report>, Divergence> {
    let diverged = |event: usize, detail: String| Divergence { event, detail };
    let Some((first, rest)) = records.split_first() else {
        return Err(diverged(1, "the journal is empty".into()));
    };
    let mut state = State::start(&first.event).map_err(|e| diverged(1, e))?;
    for (n, record) in rest.iter().enumerate() {
        let n = n + 2;
        let step = state.next();
        let agrees = match (&record.event, &step) {
            (Event::ModelReplied { request, .. }, Step::CallModel(r)) => {
                let now = fingerprint(r);
                if *request != now {
                    let detail = format!("the model request changed ({request} is now {now})");
                    return Err(diverged(n, detail));
                }
                true
            }
            (Event::ToolsStarted { calls }, Step::RunTools(open)) => {
                calls.iter().all(|c| open.contains(c))
            }
            (Event::ToolFinished { call, .. }, Step::RunTools(open)) => open.contains(call),
            // Time is an input like any other: the recording says it ran out.
            (
                Event::Finished {
                    outcome:
                        Outcome::Stopped {
                            reason: Stop::Timeout,
                        },
                },
                Step::CallModel(_) | Step::RunTools(_),
            ) => true,
            (Event::Finished { outcome }, Step::Finish(o)) => outcome == o,
            _ => false,
        };
        if !agrees {
            let detail = format!(
                "recorded {}, but the runtime would now {}",
                name(&record.event),
                describe(&step)
            );
            return Err(diverged(n, detail));
        }
        state.apply(&record.event).map_err(|e| diverged(n, e))?;
    }
    let outcome = state.outcome.clone();
    Ok(outcome.map(|o| Report::new(state, o)))
}

fn name(e: &Event) -> String {
    match e {
        Event::Started { .. } => "a start".into(),
        Event::ModelReplied { .. } => "a model reply".into(),
        Event::ToolsStarted { calls } => format!("tool calls {calls:?} starting"),
        Event::ToolFinished { call, .. } => format!("tool call {call} finishing"),
        Event::Finished { outcome } => format!("the end ({outcome:?})"),
    }
}

fn describe(s: &Step) -> String {
    match s {
        Step::CallModel(_) => "call the model".into(),
        Step::RunTools(c) => format!("run tool calls {c:?}"),
        Step::Finish(o) => format!("finish ({o:?})"),
        Step::Done(_) => "do nothing, as the run is over".into(),
    }
}
