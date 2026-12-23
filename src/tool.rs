//! Things a model can do.

use crate::ToolSpec;
use async_trait::async_trait;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeMap, future::Future, marker::PhantomData, sync::Arc};

/// What to do with a call that was cut off by a crash.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnInterrupt {
    /// Run it again. Only for calls that are safe to repeat.
    Retry,
    /// Tell the model that the outcome is unknown and let it decide.
    Report,
}

/// An action offered to the model.
#[async_trait]
pub trait Tool: Send + Sync + 'static {
    /// How it is described to the model.
    fn spec(&self) -> ToolSpec;

    /// What to do if a crash leaves the outcome unknown. The default never
    /// repeats a call.
    fn on_interrupt(&self) -> OnInterrupt {
        OnInterrupt::Report
    }

    /// Runs it. An `Err` is shown to the model as a failed call, not treated
    /// as a failure of the run.
    async fn call(&self, input: Value) -> Result<String, String>;
}

/// What a call produced.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolOutput {
    /// What the model sees.
    pub content: String,
    /// Whether the call failed.
    pub is_error: bool,
}

impl ToolOutput {
    pub(crate) fn error(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            is_error: true,
        }
    }
}

/// A [`Tool`] made from an async function with typed arguments.
pub struct FnTool<I, F> {
    spec: ToolSpec,
    on_interrupt: OnInterrupt,
    run: F,
    input: PhantomData<fn(I)>,
}

impl<I, F, Fut> FnTool<I, F>
where
    I: DeserializeOwned + Send + 'static,
    F: Fn(I) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<String, String>> + Send + 'static,
{
    /// `input_schema` is the JSON Schema shown to the model. Arguments that do
    /// not deserialize into `I` are reported to the model as an error.
    pub fn new(
        name: impl Into<String>,
        description: impl Into<String>,
        input_schema: Value,
        run: F,
    ) -> Self {
        Self {
            spec: ToolSpec {
                name: name.into(),
                description: description.into(),
                input_schema,
            },
            on_interrupt: OnInterrupt::Report,
            run,
            input: PhantomData,
        }
    }

    /// Declares the tool safe to run again after a crash.
    pub fn repeatable(mut self) -> Self {
        self.on_interrupt = OnInterrupt::Retry;
        self
    }
}

#[async_trait]
impl<I, F, Fut> Tool for FnTool<I, F>
where
    I: DeserializeOwned + Send + 'static,
    F: Fn(I) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<String, String>> + Send + 'static,
{
    fn spec(&self) -> ToolSpec {
        self.spec.clone()
    }
    fn on_interrupt(&self) -> OnInterrupt {
        self.on_interrupt
    }
    async fn call(&self, input: Value) -> Result<String, String> {
        let input = serde_json::from_value(input).map_err(|e| format!("invalid arguments: {e}"))?;
        (self.run)(input).await
    }
}

/// The tools an agent may use, by name. The order shown to the model is
/// alphabetical, so it never varies between runs.
#[derive(Clone, Default)]
pub struct Toolbox(BTreeMap<String, Arc<dyn Tool>>);

impl Toolbox {
    /// No tools.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a tool, replacing any with the same name.
    pub fn with(mut self, tool: impl Tool) -> Self {
        self.0.insert(tool.spec().name, Arc::new(tool));
        self
    }

    /// Descriptions for the model.
    pub fn specs(&self) -> Vec<ToolSpec> {
        self.0.values().map(|t| t.spec()).collect()
    }

    pub(crate) fn get(&self, name: &str) -> Option<&Arc<dyn Tool>> {
        self.0.get(name)
    }
}
