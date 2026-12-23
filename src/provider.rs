//! Talking to models.

use crate::{Request, Response};
use async_trait::async_trait;
use std::{fmt, sync::Arc, time::Duration};

/// A source of model replies.
///
/// Implementations should make one attempt per call and classify failures;
/// the runtime does the retrying, so that attempts are counted and traced.
#[async_trait]
pub trait Provider: Send + Sync + 'static {
    /// Sends one request.
    async fn complete(&self, request: &Request) -> Result<Response, ProviderError>;
}

/// A failed model call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderError {
    /// Description for people.
    pub message: String,
    /// Whether the same request might succeed later.
    pub retryable: bool,
    /// How long the provider asked us to wait.
    pub retry_after: Option<Duration>,
}

impl ProviderError {
    /// A failure worth retrying, such as a rate limit.
    pub fn transient(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            retryable: true,
            retry_after: None,
        }
    }

    /// A failure that will not fix itself, such as a bad API key.
    pub fn permanent(message: impl Into<String>) -> Self {
        Self {
            retryable: false,
            ..Self::transient(message)
        }
    }
}

impl fmt::Display for ProviderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ProviderError {}

type Reply = dyn Fn(&Request) -> Result<Response, ProviderError> + Send + Sync;

/// A provider that computes replies with a function.
///
/// Deriving the reply from the request, not from a counter, keeps a mock
/// correct under concurrency and after a resume.
#[derive(Clone)]
pub struct MockProvider {
    reply: Arc<Reply>,
    latency: Duration,
}

impl MockProvider {
    /// Answers every request with `reply`.
    pub fn new(
        reply: impl Fn(&Request) -> Result<Response, ProviderError> + Send + Sync + 'static,
    ) -> Self {
        Self {
            reply: Arc::new(reply),
            latency: Duration::ZERO,
        }
    }

    /// Waits this long before each reply.
    pub fn latency(mut self, latency: Duration) -> Self {
        self.latency = latency;
        self
    }
}

#[async_trait]
impl Provider for MockProvider {
    async fn complete(&self, request: &Request) -> Result<Response, ProviderError> {
        if !self.latency.is_zero() {
            tokio::time::sleep(self.latency).await;
        }
        (self.reply)(request)
    }
}
