//! Claude, through Anthropic's official SDK.

use crate::{Block, Message, Provider, ProviderError, Request, Response, Role, StopReason, Usage};
use anthropic::{
    types::messages::{
        self as api, CacheControl, ContentBlock, ContentBlockParam, MessageCreateParams,
        MessageParam, OutputConfig, ToolInputSchema, ToolResultBlockParam, ToolUseBlockParam,
    },
    CallError, Client,
};
use async_trait::async_trait;

/// Calls Claude models over the Messages API.
///
/// Reasoning blocks are kept and sent back exactly as received, as the API
/// requires. The conversation is cached between turns, which makes long tool
/// loops much cheaper.
#[derive(Clone)]
pub struct Claude {
    client: Client,
}

impl Claude {
    /// Finds credentials the way the SDK does, for example in
    /// `ANTHROPIC_API_KEY` or an `ant auth login` profile.
    pub fn from_env() -> anthropic::Result<Self> {
        Ok(Self::new(Client::from_env()?))
    }

    /// Uses a client you configured.
    pub fn new(client: Client) -> Self {
        Self { client }
    }
}

#[async_trait]
impl Provider for Claude {
    async fn complete(&self, request: &Request) -> Result<Response, ProviderError> {
        let params = params(request)?;
        // Streaming keeps long replies from hitting HTTP timeouts. The
        // runtime does the retrying, so the SDK must not.
        let call = self.client.messages().create_stream(&params).max_retries(0);
        let stream = call.accumulate().await.map_err(classify)?;
        let message = stream.final_message().await;
        response(message.map_err(|e| ProviderError {
            message: e.to_string(),
            retryable: e.is_retryable(),
            retry_after: None,
        })?)
    }
}

fn invalid(what: &str, e: impl std::fmt::Display) -> ProviderError {
    ProviderError::permanent(format!("invalid {what}: {e}"))
}

fn params(r: &Request) -> Result<MessageCreateParams, ProviderError> {
    let messages: Vec<_> = r.messages.iter().map(message).collect::<Result<_, _>>()?;
    let mut p = MessageCreateParams::new(r.model.as_str(), messages, i64::from(r.max_tokens))
        .cache_control(CacheControl::ephemeral());
    if !r.system.is_empty() {
        p = p.system(r.system.as_str());
    }
    if let Some(e) = &r.effort {
        let effort = serde_json::from_value(e.as_str().into()).map_err(|x| invalid("effort", x))?;
        let effort: api::EffortLevel = effort;
        p = p.output_config(OutputConfig::new().effort(effort));
    }
    for t in &r.tools {
        let schema = ToolInputSchema::try_from(t.input_schema.clone())
            .map_err(|e| invalid("tool schema", e))?;
        let tool = api::Tool::new(t.name.as_str(), schema).description(t.description.as_str());
        p = p.add_tool(tool);
    }
    Ok(p)
}

fn message(m: &Message) -> Result<MessageParam, ProviderError> {
    let blocks: Vec<_> = (m.content.iter())
        // The API rejects empty text blocks.
        .filter(|b| !matches!(b, Block::Text { text } if text.is_empty()))
        .map(block)
        .collect::<Result<_, _>>()?;
    Ok(match m.role {
        Role::User => MessageParam::user(blocks),
        Role::Assistant => MessageParam::assistant(blocks),
    })
}

fn block(b: &Block) -> Result<ContentBlockParam, ProviderError> {
    Ok(match b {
        Block::Text { text } => ContentBlockParam::text(text.as_str()),
        Block::ToolUse { id, name, input } => ToolUseBlockParam::builder()
            .id(id.as_str())
            .input(input.clone())
            .name(name.as_str())
            .build()
            .into(),
        Block::ToolResult {
            id,
            content,
            is_error,
        } => ToolResultBlockParam::new(id.as_str())
            .content(content.as_str())
            .is_error(*is_error)
            .into(),
        Block::Opaque { data } => {
            let block: ContentBlock =
                serde_json::from_value(data.clone()).map_err(|e| invalid("stored block", e))?;
            block.into()
        }
    })
}

fn response(m: api::Message) -> Result<Response, ProviderError> {
    let content = (m.content.into_iter())
        .map(|b| {
            Ok(match b {
                ContentBlock::Text(t) => Block::Text { text: t.text },
                ContentBlock::ToolUse(t) => Block::ToolUse {
                    id: t.id,
                    name: t.name,
                    input: serde_json::to_value(t.input).map_err(|e| invalid("tool input", e))?,
                },
                other => Block::Opaque {
                    data: serde_json::to_value(other).map_err(|e| invalid("block", e))?,
                },
            })
        })
        .collect::<Result<_, ProviderError>>()?;
    let stop = match m.stop_reason {
        Some(api::StopReason::EndTurn) => StopReason::EndTurn,
        Some(api::StopReason::ToolUse) => StopReason::ToolUse,
        Some(api::StopReason::MaxTokens) => StopReason::MaxTokens,
        Some(api::StopReason::Refusal) => StopReason::Refusal,
        Some(other) => StopReason::Other(other.as_str().to_owned()),
        None => StopReason::Other("none".into()),
    };
    let count = |n: Option<i64>| n.unwrap_or(0).max(0) as u64;
    Ok(Response {
        content,
        stop,
        usage: Usage {
            input: count(Some(m.usage.input_tokens)),
            output: count(Some(m.usage.output_tokens)),
            cache_read: count(m.usage.cache_read_input_tokens),
            cache_write: count(m.usage.cache_creation_input_tokens),
        },
    })
}

fn classify(e: CallError) -> ProviderError {
    let retry_after = match &e {
        CallError::Api(a) => a.retry_after(),
        _ => None,
    };
    ProviderError {
        message: e.to_string(),
        retryable: e.is_retryable(),
        retry_after,
    }
}
