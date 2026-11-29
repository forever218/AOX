use std::sync::Arc;

use aox_types::{ContentBlock, ToolResult};
use serde_json::Value;

use crate::{schema::validate_schema, ToolCapabilities, ToolError, ToolSpec};

#[derive(Clone, Debug, PartialEq)]
pub struct ToolCallView {
    pub name: String,
    pub input: Value,
    pub capabilities: ToolCapabilities,
}

impl ToolCallView {
    #[must_use]
    pub fn new(name: impl Into<String>, input: Value, capabilities: ToolCapabilities) -> Self {
        Self {
            name: name.into(),
            input,
            capabilities,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PreToolDecision {
    Allow,
    Deny(String),
    Cancel(String),
    Ask(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum PostToolDecision {
    AcceptContent(Vec<ContentBlock>),
    AcceptValue(Value),
    Block(String),
}

/// Canonical presentation of a structured tool value: its `text` field when
/// present, otherwise compact JSON.
#[must_use]
pub fn render_value(value: &Value) -> String {
    if let Some(text) = value.get("text").and_then(Value::as_str) {
        return text.to_string();
    }
    serde_json::to_string(value).unwrap_or_else(|_| value.to_string())
}

pub trait ToolPreHook: Send + Sync {
    fn check(&self, call: &ToolCallView) -> PreToolDecision;
}

pub trait ToolGuard: Send + Sync {
    fn guard(&self, call: &ToolCallView) -> Result<(), String>;
}

pub trait ToolPostHook: Send + Sync {
    fn check(&self, call: &ToolCallView, result: &ToolResult) -> PostToolDecision;
}

#[derive(Default, Clone)]
pub struct ToolPipeline {
    pre: Vec<Arc<dyn ToolPreHook>>,
    guards: Vec<Arc<dyn ToolGuard>>,
    post: Vec<Arc<dyn ToolPostHook>>,
}

impl ToolPipeline {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn with_pre_hook(mut self, hook: Arc<dyn ToolPreHook>) -> Self {
        self.pre.push(hook);
        self
    }

    #[must_use]
    pub fn with_guard(mut self, guard: Arc<dyn ToolGuard>) -> Self {
        self.guards.push(guard);
        self
    }

    #[must_use]
    pub fn with_post_hook(mut self, hook: Arc<dyn ToolPostHook>) -> Self {
        self.post.push(hook);
        self
    }

    /// Validates a successful result against its declared output schema and
    /// freezes structured meta as the canonical value. Text-only tools
    /// validate a synthesized `{"text": ...}` value without storing a copy.
    pub fn finalize_output(
        spec: &ToolSpec,
        mut result: ToolResult,
    ) -> Result<ToolResult, ToolError> {
        if result.is_error {
            return Ok(result);
        }
        let declared = !matches!(&spec.schema.output, Value::Object(map) if map.is_empty());
        let value = result
            .meta
            .clone()
            .unwrap_or_else(|| serde_json::json!({"text": result.text_content()}));
        if declared {
            validate_schema(&spec.schema.output, &value).map_err(|message| {
                ToolError::new(format!("tool output failed its schema: {message}"))
                    .with_code(aox_types::ErrorCode::ToolResultBlocked)
            })?;
        }
        if result.meta.is_some() {
            result.canonical = result.meta.clone();
        }
        if result.content.is_empty() {
            result.content = vec![ContentBlock::text(render_value(&value))];
        }
        Ok(result)
    }

    pub fn validate_input(spec: &ToolSpec, input: &Value) -> Result<(), ToolError> {
        if !input.is_object() {
            return Err(ToolError::new("tool arguments must be a JSON object")
                .with_code(aox_types::ErrorCode::InvalidArguments));
        }
        validate_schema(&spec.schema.parameters, input).map_err(|message| {
            ToolError::new(message).with_code(aox_types::ErrorCode::InvalidArguments)
        })
    }

    #[must_use]
    pub fn pre_execute(&self, call: &ToolCallView) -> PreToolDecision {
        for hook in &self.pre {
            match hook.check(call) {
                PreToolDecision::Allow => {}
                decision => return decision,
            }
        }
        PreToolDecision::Allow
    }

    pub fn check_guards(&self, call: &ToolCallView) -> Result<(), ToolError> {
        for guard in &self.guards {
            if let Err(reason) = guard.guard(call) {
                return Err(ToolError::new(reason).with_code(aox_types::ErrorCode::ToolGuardDenied));
            }
        }
        Ok(())
    }

    pub fn post_execute(
        &self,
        call: &ToolCallView,
        mut result: ToolResult,
    ) -> Result<ToolResult, ToolError> {
        for hook in &self.post {
            match hook.check(call, &result) {
                PostToolDecision::AcceptContent(content) => {
                    result.content = content;
                }
                PostToolDecision::AcceptValue(value) => {
                    // A replaced value owns both the presentation and meta so
                    // spill, compaction, and cards agree after the hook.
                    result.content = vec![ContentBlock::text(render_value(&value))];
                    result.meta = Some(value);
                }
                PostToolDecision::Block(reason) => {
                    return Err(
                        ToolError::new(reason).with_code(aox_types::ErrorCode::ToolResultBlocked)
                    );
                }
            }
        }
        Ok(result)
    }
}
