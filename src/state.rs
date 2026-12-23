//! The decision-making core. It performs no I/O and never looks at a clock,
//! so the same events always lead to the same next step.

use crate::{
    event::{Event, Outcome, Stop, VERSION},
    Agent, Block, Cost, Message, Request, Role, StopReason, ToolOutput, ToolSpec, Usage,
};
use serde_json::Value;
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum CallState {
    Pending,
    /// Started, with no result recorded.
    Started,
    Done(ToolOutput),
}

#[derive(Debug, Clone)]
pub(crate) struct Call {
    pub id: String,
    pub name: String,
    pub input: Value,
    pub state: CallState,
}

/// What should happen next.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Step {
    CallModel(Request),
    /// Positions of calls without a result.
    RunTools(Vec<usize>),
    Finish(Outcome),
    Done(Outcome),
}

/// A run, reconstructed from its events.
#[derive(Debug, Clone)]
pub(crate) struct State {
    pub agent: Agent,
    pub tools: Vec<ToolSpec>,
    pub input: String,
    pub messages: Vec<Message>,
    /// Tool calls in the latest reply.
    pub calls: Vec<Call>,
    stop: Option<StopReason>,
    pub usage: Usage,
    /// `None` once any reply had an unknown price.
    pub cost: Option<Cost>,
    pub turns: u32,
    pub tool_calls: u32,
    pub outcome: Option<Outcome>,
}

impl State {
    /// Builds a state from the first event of a run.
    pub fn start(event: &Event) -> Result<Self, String> {
        let Event::Started {
            version,
            agent,
            tools,
            input,
        } = event
        else {
            return Err("the first event is not `started`".into());
        };
        if *version != VERSION {
            return Err(format!("unsupported journal version {version}"));
        }
        Ok(Self {
            agent: agent.clone(),
            tools: tools.clone(),
            input: input.clone(),
            messages: vec![Message::user(input)],
            calls: Vec::new(),
            stop: None,
            usage: Usage::default(),
            cost: Some(Cost(0)),
            turns: 0,
            tool_calls: 0,
            outcome: None,
        })
    }

    /// The only way state changes. Rejects events that cannot follow.
    pub fn apply(&mut self, event: &Event) -> Result<(), String> {
        if self.outcome.is_some() {
            return Err("event after the end of the run".into());
        }
        match event {
            Event::Started { .. } => return Err("the run started twice".into()),
            Event::ModelReplied { response, cost, .. } => {
                if self.stop.is_some() {
                    return Err("model reply while not waiting for one".into());
                }
                self.turns += 1;
                self.usage += response.usage;
                self.cost = self.cost.zip(*cost).map(|(a, b)| a + b);
                self.stop = Some(response.stop.clone());
                self.calls = response.content.iter().filter_map(call).collect();
                self.messages.push(Message {
                    role: Role::Assistant,
                    content: response.content.clone(),
                });
            }
            Event::ToolsStarted { calls } => {
                for i in calls {
                    let c = self.calls.get_mut(*i).ok_or("unknown tool call started")?;
                    if matches!(c.state, CallState::Done(_)) {
                        return Err("finished tool call started again".into());
                    }
                    c.state = CallState::Started;
                }
            }
            Event::ToolFinished { call, output, .. } => {
                let c = self
                    .calls
                    .get_mut(*call)
                    .ok_or("unknown tool call finished")?;
                if c.state != CallState::Started {
                    return Err("tool call finished without being started".into());
                }
                c.state = CallState::Done(output.clone());
                self.tool_calls += 1;
                self.return_results();
            }
            Event::Finished { outcome } => self.outcome = Some(outcome.clone()),
        }
        Ok(())
    }

    /// Once every call is done, answers them all in one message, in the order
    /// they were made. Completion order must not leak into the conversation.
    fn return_results(&mut self) {
        let result = |c: &Call| match &c.state {
            CallState::Done(o) => Some(Block::ToolResult {
                id: c.id.clone(),
                content: o.content.clone(),
                is_error: o.is_error,
            }),
            _ => None,
        };
        if let Some(content) = self.calls.iter().map(result).collect() {
            self.messages.push(Message {
                role: Role::User,
                content,
            });
            self.calls.clear();
            self.stop = None;
        }
    }

    pub fn next(&self) -> Step {
        if let Some(o) = &self.outcome {
            return Step::Done(o.clone());
        }
        let stopped = |reason| Step::Finish(Outcome::Stopped { reason });
        match &self.stop {
            // Only this stop reason vouches for the calls: a reply cut short
            // can end in half of one.
            Some(StopReason::ToolUse) if !self.calls.is_empty() => {
                let open =
                    |(i, c): (usize, &Call)| (!matches!(c.state, CallState::Done(_))).then_some(i);
                Step::RunTools(self.calls.iter().enumerate().filter_map(open).collect())
            }
            Some(StopReason::ToolUse) => stopped(Stop::Other("tool_use without a call".into())),
            Some(StopReason::EndTurn) => Step::Finish(Outcome::Completed {
                text: self.messages.last().map(Message::text).unwrap_or_default(),
            }),
            Some(StopReason::MaxTokens) => stopped(Stop::MaxTokens),
            Some(StopReason::Refusal) => stopped(Stop::Refusal),
            Some(StopReason::Other(r)) => stopped(Stop::Other(r.clone())),
            None => {
                let l = &self.agent.limits;
                if self.turns >= l.max_turns {
                    stopped(Stop::MaxTurns)
                } else if l.max_total_tokens.is_some_and(|m| self.usage.total() >= m) {
                    stopped(Stop::TokenBudget)
                } else if l.max_cost.is_some_and(|m| self.cost.is_none_or(|c| c >= m)) {
                    stopped(Stop::CostBudget)
                } else {
                    Step::CallModel(self.request())
                }
            }
        }
    }

    fn request(&self) -> Request {
        Request {
            model: self.agent.model.clone(),
            system: self.agent.system.clone(),
            max_tokens: self.agent.max_tokens,
            effort: self.agent.effort.clone(),
            tools: self.tools.clone(),
            messages: self.messages.clone(),
        }
    }
}

fn call(b: &Block) -> Option<Call> {
    match b {
        Block::ToolUse { id, name, input } => Some(Call {
            id: id.clone(),
            name: name.clone(),
            input: input.clone(),
            state: CallState::Pending,
        }),
        _ => None,
    }
}

/// A hash of the request that does not depend on JSON key order.
pub(crate) fn fingerprint(r: &Request) -> String {
    fn feed(h: &mut Sha256, v: &Value) {
        match v {
            Value::Object(m) => {
                let mut keys: Vec<_> = m.keys().collect();
                keys.sort();
                h.update(b"{");
                for k in keys {
                    h.update(Value::from(k.as_str()).to_string());
                    h.update(b":");
                    feed(h, &m[k]);
                    h.update(b",");
                }
                h.update(b"}");
            }
            Value::Array(a) => {
                h.update(b"[");
                for v in a {
                    feed(h, v);
                    h.update(b",");
                }
                h.update(b"]");
            }
            leaf => h.update(leaf.to_string()),
        }
    }
    let mut h = Sha256::new();
    feed(&mut h, &serde_json::json!(r));
    h.finalize()[..16]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
