//! Deferred tool admission and the search tool. A deferred tool stays out of
//! the request schema until a search admits it for later steps.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use aox_types::{ContentBlock, ToolResult, ToolSchema};
use futures_util::future::BoxFuture;
use serde_json::{json, Value};

use crate::{Tool, ToolContext, ToolError, ToolSpec};

pub const MAX_SEARCH_RESULTS: usize = 20;

#[derive(Debug, Default)]
pub struct ToolAdmission {
    admitted: Mutex<BTreeSet<String>>,
    generation: AtomicU64,
}

impl ToolAdmission {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn admit<I, S>(&self, names: I)
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let mut admitted = self
            .admitted
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let before = admitted.len();
        admitted.extend(names.into_iter().map(Into::into));
        if admitted.len() != before {
            self.generation.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// Monotonic count of admissions. The agent recomputes tool schemas when
    /// this changes in the middle of a turn.
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    #[must_use]
    pub fn is_admitted(&self, name: &str) -> bool {
        self.admitted
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .contains(name)
    }

    #[must_use]
    pub fn admitted(&self) -> BTreeSet<String> {
        self.admitted
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

/// Searches deferred tools by name, description, or hint and admits the
/// matches. Non-deferred tools are already in the schema and are not listed.
pub struct ToolSearchTool {
    deferred: Vec<ToolSpec>,
    admission: Arc<ToolAdmission>,
}

impl ToolSearchTool {
    #[must_use]
    pub fn new(tools: Vec<ToolSpec>, admission: Arc<ToolAdmission>) -> Self {
        Self {
            deferred: tools.into_iter().filter(|spec| spec.deferred).collect(),
            admission,
        }
    }

    #[must_use]
    pub fn deferred_names(&self) -> Vec<String> {
        self.deferred
            .iter()
            .map(|spec| spec.schema.name.clone())
            .collect()
    }
}

impl Tool for ToolSearchTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec::new(
            ToolSchema::new(
                "tool_search",
                "Search deferred tools by name or description and make matching tools available on the next step.",
                json!({
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {
                        "query": {"type": "string", "minLength": 1}
                    },
                    "required": ["query"]
                }),
            )
            .with_output(json!({
                "type": "object",
                "required": ["tools"],
                "properties": {"tools": {"type": "array", "items": {"type": "string"}}}
            })),
            true,
        )
        .with_capabilities(crate::ToolCapabilities {
            read_only: true,
            concurrency_safe: true,
            destructive: false,
            open_world: false,
        })
        .with_search_hint("tool_search: find deferred tools by keyword")
    }

    fn execute<'a>(
        &'a self,
        input: Value,
        context: ToolContext,
    ) -> BoxFuture<'a, Result<ToolResult, ToolError>> {
        Box::pin(async move {
            let query = input
                .get("query")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase();
            if query.is_empty() {
                return Err(ToolError::new("tool_search requires a query")
                    .with_code(aox_types::ErrorCode::InvalidArguments));
            }
            let mut names = Vec::new();
            let mut lines = Vec::new();
            for spec in &self.deferred {
                let haystack = format!(
                    "{} {} {}",
                    spec.schema.name,
                    spec.schema.description,
                    spec.search_hint.as_deref().unwrap_or_default()
                )
                .to_ascii_lowercase();
                if !haystack.contains(&query) {
                    continue;
                }
                names.push(spec.schema.name.clone());
                lines.push(format!(
                    "- {}: {}",
                    spec.schema.name, spec.schema.description
                ));
                if names.len() >= MAX_SEARCH_RESULTS {
                    break;
                }
            }
            self.admission.admit(names.clone());
            let text = if lines.is_empty() {
                "No deferred tools matched.".to_string()
            } else {
                format!(
                    "Matching tools are available from the next step:\n{}",
                    lines.join("\n")
                )
            };
            let mut result = ToolResult {
                call_id: context.call_id,
                content: vec![ContentBlock::text(text)],
                is_error: false,
                meta: Some(json!({"tools": names})),
                error: None,
                canonical: None,
            };
            result.canonical = result.meta.clone();
            Ok(result)
        })
    }
}

/// Admits named deferred tools without searching. MCP on-demand catalogs use
/// it so the model can load a known tool directly.
pub struct LoadToolsTool {
    deferred: BTreeSet<String>,
    admission: Arc<ToolAdmission>,
}

impl LoadToolsTool {
    #[must_use]
    pub fn new(deferred: impl IntoIterator<Item = String>, admission: Arc<ToolAdmission>) -> Self {
        Self {
            deferred: deferred.into_iter().collect(),
            admission,
        }
    }
}

impl Tool for LoadToolsTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec::new(
            ToolSchema::new(
                "load_tools",
                "Load named deferred tools into the next request. Use names from tool_search results or the on-demand MCP catalog.",
                json!({
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {
                        "tools": {
                            "type": "array",
                            "minItems": 1,
                            "items": {"type": "string"}
                        }
                    },
                    "required": ["tools"]
                }),
            )
            .with_output(json!({
                "type": "object",
                "required": ["tools"],
                "properties": {"tools": {"type": "array", "items": {"type": "string"}}}
            })),
            false,
        )
        .with_capabilities(crate::ToolCapabilities {
            read_only: true,
            concurrency_safe: false,
            destructive: false,
            open_world: false,
        })
        .with_search_hint("load_tools: load named deferred MCP tools")
    }

    fn execute<'a>(
        &'a self,
        input: Value,
        context: ToolContext,
    ) -> BoxFuture<'a, Result<ToolResult, ToolError>> {
        Box::pin(async move {
            let Some(requested) = input.get("tools").and_then(Value::as_array) else {
                return Err(ToolError::new("missing array field 'tools'")
                    .with_code(aox_types::ErrorCode::InvalidArguments));
            };
            if requested.is_empty() {
                return Err(ToolError::new("load_tools requires at least one tool name")
                    .with_code(aox_types::ErrorCode::InvalidArguments));
            }
            let mut names = Vec::new();
            let mut unknown = Vec::new();
            for name in requested.iter().filter_map(Value::as_str) {
                if !self.deferred.contains(name) {
                    unknown.push(name.to_string());
                } else if !names.iter().any(|existing| existing == name) {
                    names.push(name.to_string());
                }
            }
            if !unknown.is_empty() {
                return Err(ToolError::new(format!(
                    "no deferred tool named {}",
                    unknown.join(", ")
                ))
                .with_code(aox_types::ErrorCode::InvalidArguments));
            }
            self.admission.admit(names.clone());
            let text = format!("Loaded: {}.", names.join(", "));
            let mut result = ToolResult {
                call_id: context.call_id,
                content: vec![ContentBlock::text(text)],
                is_error: false,
                meta: Some(json!({"tools": names})),
                error: None,
                canonical: None,
            };
            result.canonical = result.meta.clone();
            Ok(result)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{EchoTool, Tool};
    use aox_types::ToolCallId;

    #[tokio::test]
    async fn load_tools_admits_only_known_deferred_names() {
        let admission = Arc::new(ToolAdmission::new());
        let tool = LoadToolsTool::new(vec!["echo".to_string()], admission.clone());
        let context = ToolContext::new(ToolCallId::new("load").unwrap(), ".");
        let result = tool
            .execute(json!({"tools": ["echo"]}), context.clone())
            .await
            .unwrap();
        assert!(!result.is_error);
        assert!(admission.is_admitted("echo"));
        let error = tool
            .execute(json!({"tools": ["missing"]}), context)
            .await
            .unwrap_err();
        assert_eq!(error.code, aox_types::ErrorCode::InvalidArguments);
    }

    #[test]
    fn admission_generation_counts_only_new_names() {
        let admission = ToolAdmission::new();
        assert_eq!(admission.generation(), 0);
        admission.admit(["echo"]);
        assert_eq!(admission.generation(), 1);
        admission.admit(["echo"]);
        assert_eq!(admission.generation(), 1);
        admission.admit(["other"]);
        assert_eq!(admission.generation(), 2);
    }

    #[test]
    fn the_echo_tool_is_still_registerable_as_deferred() {
        let mut registry = crate::ToolRegistry::new();
        registry.register_deferred(Arc::new(EchoTool));
        let admission = Arc::new(ToolAdmission::new());
        let tool = LoadToolsTool::new(
            registry
                .all_specs()
                .into_iter()
                .filter(|spec| spec.deferred)
                .map(|spec| spec.schema.name),
            admission.clone(),
        );
        let spec = tool.spec();
        assert_eq!(spec.schema.name, "load_tools");
        admission.admit(["echo"]);
        assert!(admission.is_admitted("echo"));
    }
}
