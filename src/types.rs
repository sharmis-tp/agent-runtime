//! The provider-neutral conversation model.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Who sent a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// The user, or the runtime returning tool results.
    User,
    /// The model.
    Assistant,
}

/// One piece of a message.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Block {
    /// Plain text.
    Text {
        /// The text.
        text: String,
    },
    /// The model asks for a tool to be run.
    ToolUse {
        /// Provider-assigned id, echoed in the result.
        id: String,
        /// Tool name.
        name: String,
        /// Arguments.
        input: Value,
    },
    /// The answer to a [`Block::ToolUse`].
    ToolResult {
        /// Id of the call being answered.
        id: String,
        /// What the model sees.
        content: String,
        /// Whether the call failed.
        is_error: bool,
    },
    /// Something only the provider understands, such as signed reasoning. It
    /// is stored and sent back unchanged.
    Opaque {
        /// The provider's own representation.
        data: Value,
    },
}

/// One turn of the conversation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Message {
    /// Sender.
    pub role: Role,
    /// Contents, in order.
    pub content: Vec<Block>,
}

impl Message {
    /// A user message holding only text.
    pub fn user(text: impl Into<String>) -> Self {
        Self {
            role: Role::User,
            content: vec![Block::Text { text: text.into() }],
        }
    }

    /// All text blocks joined together.
    pub fn text(&self) -> String {
        let text = |b: &Block| match b {
            Block::Text { text } => Some(text.clone()),
            _ => None,
        };
        self.content.iter().filter_map(text).collect()
    }
}

/// How a tool is described to the model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolSpec {
    /// Unique name.
    pub name: String,
    /// What it does and when to use it.
    pub description: String,
    /// JSON Schema of the arguments.
    pub input_schema: Value,
}

/// Everything a provider needs for one model call.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Request {
    /// Model id.
    pub model: String,
    /// System prompt.
    pub system: String,
    /// Limit on generated tokens.
    pub max_tokens: u32,
    /// Provider-specific reasoning effort, if set.
    pub effort: Option<String>,
    /// Available tools.
    pub tools: Vec<ToolSpec>,
    /// Conversation so far.
    pub messages: Vec<Message>,
}

/// Why the model stopped.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    /// It finished its answer.
    EndTurn,
    /// It wants tools to be run.
    ToolUse,
    /// It hit `max_tokens`.
    MaxTokens,
    /// It, or a safety system, declined.
    Refusal,
    /// Anything else, by the provider's name for it.
    Other(String),
}

/// Tokens consumed. The four counts do not overlap.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    /// Input tokens at the normal rate.
    pub input: u64,
    /// Generated tokens.
    pub output: u64,
    /// Input tokens read from the provider's cache.
    #[serde(default)]
    pub cache_read: u64,
    /// Input tokens written to the provider's cache.
    #[serde(default)]
    pub cache_write: u64,
}

impl Usage {
    /// All tokens, whatever their rate.
    pub fn total(&self) -> u64 {
        self.input + self.output + self.cache_read + self.cache_write
    }
}

impl std::ops::AddAssign for Usage {
    fn add_assign(&mut self, o: Self) {
        self.input += o.input;
        self.output += o.output;
        self.cache_read += o.cache_read;
        self.cache_write += o.cache_write;
    }
}

/// A model's reply.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Response {
    /// Contents, in order.
    pub content: Vec<Block>,
    /// Why it stopped.
    pub stop: StopReason,
    /// Tokens consumed.
    pub usage: Usage,
}

impl Response {
    /// A final text answer. Handy for mock providers.
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            content: vec![Block::Text { text: text.into() }],
            stop: StopReason::EndTurn,
            usage: Usage::default(),
        }
    }

    /// A request to run `(id, name, input)` tools. Handy for mock providers.
    pub fn tools<'a>(calls: impl IntoIterator<Item = (&'a str, &'a str, Value)>) -> Self {
        let block = |(id, name, input): (&str, &str, Value)| Block::ToolUse {
            id: id.into(),
            name: name.into(),
            input,
        };
        Self {
            content: calls.into_iter().map(block).collect(),
            stop: StopReason::ToolUse,
            usage: Usage::default(),
        }
    }

    /// Sets the token counts.
    pub fn with_usage(mut self, input: u64, output: u64) -> Self {
        self.usage = Usage {
            input,
            output,
            ..Usage::default()
        };
        self
    }
}
