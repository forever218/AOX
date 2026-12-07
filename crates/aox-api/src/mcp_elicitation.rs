//! Host answers for MCP `elicitation/create`: hooks first, then the durable
//! question gate.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use aox_mcp::{ElicitationHandler, ElicitationResult};
use aox_tools::QuestionGate;
use aox_types::{
    QuestionIntent, QuestionOutcome, ToolCallId, UserAnswer, UserAnswerBatch, UserQuestion,
    UserQuestionOption, UserQuestionRequest,
};
use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

pub(crate) struct ApiElicitationHandler {
    gate: Arc<crate::subagents::ProjectedQuestionGate>,
    questions: bool,
    hooks: aox_hooks::HookRegistry,
    counter: AtomicU64,
}

impl ApiElicitationHandler {
    pub(crate) fn new(
        gate: Arc<crate::subagents::ProjectedQuestionGate>,
        questions: bool,
        hooks: aox_hooks::HookRegistry,
    ) -> Self {
        Self {
            gate,
            questions,
            hooks,
            counter: AtomicU64::new(1),
        }
    }

    fn hooks(&self, server: &str, params: &Value) -> Option<Value> {
        let report = self
            .hooks
            .run(aox_hooks::HookEvent::Elicitation, Some(server), params);
        if report.is_deny() {
            return Some(json!({"action": "decline"}));
        }
        report.output
    }
}

impl ElicitationHandler for ApiElicitationHandler {
    fn elicit<'a>(
        &'a self,
        server: &'a str,
        params: Value,
        cancel: CancellationToken,
    ) -> BoxFuture<'a, ElicitationResult> {
        Box::pin(async move {
            if let Some(output) = self.hooks(server, &params) {
                return hook_result(&output);
            }
            if !self.questions {
                return ElicitationResult::cancel();
            }
            let Some(form) = Form::parse(&params) else {
                return ElicitationResult::decline();
            };
            let request = UserQuestionRequest {
                call_id: ToolCallId::new(format!(
                    "mcp-elicit-{}-{}",
                    self.counter.fetch_add(1, Ordering::Relaxed),
                    server
                ))
                .unwrap_or_else(|_| ToolCallId::new("mcp-elicit").expect("literal id")),
                intent: QuestionIntent::Approval,
                detail: Some(form.message().to_string()),
                questions: form.questions(),
            };
            match self.gate.ask(&request, &cancel).await {
                QuestionOutcome::Answered(batch) => form.encode(&batch),
                QuestionOutcome::Cancelled => ElicitationResult::cancel(),
                QuestionOutcome::Unavailable => ElicitationResult::cancel(),
            }
        })
    }
}

fn hook_result(output: &Value) -> ElicitationResult {
    match output.get("action").and_then(Value::as_str) {
        Some("accept") => {
            ElicitationResult::accept(output.get("content").cloned().unwrap_or_else(|| json!({})))
        }
        Some("decline") => ElicitationResult::decline(),
        Some("cancel") => ElicitationResult::cancel(),
        _ if output.get("content").is_some() => {
            ElicitationResult::accept(output["content"].clone())
        }
        _ => ElicitationResult::decline(),
    }
}

enum Form {
    Fields { message: String, fields: Vec<Field> },
    Url { message: String, url: String },
}

struct Field {
    name: String,
    title: String,
    description: String,
    kind: FieldKind,
    values: Vec<Value>,
    required: bool,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum FieldKind {
    String,
    Number,
    Integer,
    Boolean,
    Array,
    Other,
}

impl Form {
    fn message(&self) -> &str {
        match self {
            Self::Fields { message, .. } | Self::Url { message, .. } => message,
        }
    }

    fn parse(params: &Value) -> Option<Self> {
        let message = params.get("message")?.as_str()?.to_string();
        if params.get("mode").and_then(Value::as_str) == Some("url") {
            let url = params.get("url")?.as_str()?.to_string();
            return Some(Self::Url { message, url });
        }
        let schema = params.get("requestedSchema")?.as_object()?;
        let properties = schema.get("properties")?.as_object()?;
        let required = schema
            .get("required")
            .and_then(Value::as_array)
            .map(|required| {
                required
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let mut fields = Vec::new();
        for (name, property) in properties {
            let kind = match property.get("type").and_then(Value::as_str) {
                Some("number") => FieldKind::Number,
                Some("integer") => FieldKind::Integer,
                Some("boolean") => FieldKind::Boolean,
                Some("array") => FieldKind::Array,
                Some("string") => FieldKind::String,
                _ => FieldKind::Other,
            };
            let values = property
                .get("enum")
                .and_then(Value::as_array)
                .or_else(|| {
                    property
                        .get("items")
                        .and_then(|items| items.get("enum"))
                        .and_then(Value::as_array)
                })
                .cloned()
                .unwrap_or_default();
            fields.push(Field {
                name: name.clone(),
                title: property
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or(name)
                    .to_string(),
                description: property
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                kind,
                values,
                required: required.iter().any(|required| required == name),
            });
        }
        Some(Self::Fields { message, fields })
    }

    fn questions(&self) -> Vec<UserQuestion> {
        match self {
            Self::Url { message, url } => vec![UserQuestion {
                id: "url".to_string(),
                header: "MCP".to_string(),
                question: format!("{message}\n\n{url}"),
                options: vec![
                    UserQuestionOption {
                        label: "Open".to_string(),
                        description: "Open this URL in a browser".to_string(),
                    },
                    UserQuestionOption {
                        label: "Decline".to_string(),
                        description: "Do not open the URL".to_string(),
                    },
                ],
                multi_select: false,
            }],
            Self::Fields { fields, .. } => fields.iter().map(Field::question).collect(),
        }
    }

    fn encode(&self, batch: &UserAnswerBatch) -> ElicitationResult {
        match self {
            Self::Url { .. } => {
                let open = batch.answers.iter().any(|answer| {
                    answer
                        .selected
                        .iter()
                        .any(|label| label.eq_ignore_ascii_case("open"))
                });
                if open {
                    ElicitationResult::accept(json!({}))
                } else {
                    ElicitationResult::decline()
                }
            }
            Self::Fields { fields, .. } => {
                let mut content = serde_json::Map::new();
                for field in fields {
                    let Some(answer) = batch.answers.iter().find(|answer| answer.id == field.name)
                    else {
                        if field.required {
                            return ElicitationResult::decline();
                        }
                        continue;
                    };
                    match field.value(answer) {
                        Some(value) => {
                            content.insert(field.name.clone(), value);
                        }
                        None if field.required => return ElicitationResult::decline(),
                        None => {}
                    }
                }
                ElicitationResult::accept(Value::Object(content))
            }
        }
    }
}

impl Field {
    fn question(&self) -> UserQuestion {
        let options = match self.kind {
            FieldKind::Boolean => ["true", "false"]
                .into_iter()
                .map(|label| UserQuestionOption {
                    label: label.to_string(),
                    description: String::new(),
                })
                .collect(),
            _ => self
                .values
                .iter()
                .map(|value| UserQuestionOption {
                    label: label_of(value),
                    description: String::new(),
                })
                .collect(),
        };
        let question = if self.description.is_empty() {
            self.title.clone()
        } else {
            format!("{}: {}", self.title, self.description)
        };
        UserQuestion {
            id: self.name.clone(),
            header: self.title.chars().take(16).collect(),
            question,
            options,
            multi_select: self.kind == FieldKind::Array,
        }
    }

    fn value(&self, answer: &UserAnswer) -> Option<Value> {
        let selected = answer.selected.first();
        match self.kind {
            FieldKind::Boolean => {
                let text = answer
                    .custom
                    .as_deref()
                    .map(str::trim)
                    .or(selected.map(String::as_str))?;
                text.parse::<bool>().ok().map(Value::Bool)
            }
            FieldKind::Integer => {
                let text = answer
                    .custom
                    .as_deref()
                    .map(str::trim)
                    .or(selected.map(String::as_str))?;
                text.parse::<i64>().ok().map(Value::from)
            }
            FieldKind::Number => {
                let text = answer
                    .custom
                    .as_deref()
                    .map(str::trim)
                    .or(selected.map(String::as_str))?;
                text.parse::<f64>()
                    .ok()
                    .and_then(serde_json::Number::from_f64)
                    .map(Value::Number)
            }
            FieldKind::Array => {
                if !self.values.is_empty() {
                    let mut array = Vec::new();
                    for label in &answer.selected {
                        if let Some(value) =
                            self.values.iter().find(|value| label_of(value) == *label)
                        {
                            array.push(value.clone());
                        }
                    }
                    for label in answer
                        .custom
                        .as_deref()
                        .map(|text| text.split(',').map(str::trim))
                        .into_iter()
                        .flatten()
                    {
                        if let Some(value) =
                            self.values.iter().find(|value| label_of(value) == label)
                        {
                            array.push(value.clone());
                        }
                    }
                    (!array.is_empty()).then_some(Value::Array(array))
                } else {
                    let text = answer.custom.as_deref().map(str::trim)?;
                    (!text.is_empty()).then(|| {
                        Value::Array(
                            text.split(',')
                                .map(str::trim)
                                .filter(|part| !part.is_empty())
                                .map(|part| Value::String(part.to_string()))
                                .collect(),
                        )
                    })
                }
            }
            FieldKind::String | FieldKind::Other => {
                if !self.values.is_empty() {
                    if let Some(label) = answer.custom.as_deref().map(str::trim) {
                        if !label.is_empty() {
                            return self
                                .values
                                .iter()
                                .find(|value| label_of(value) == label)
                                .cloned()
                                .or_else(|| Some(Value::String(label.to_string())));
                        }
                    }
                    selected
                        .and_then(|label| {
                            self.values
                                .iter()
                                .find(|value| label_of(value) == *label)
                                .cloned()
                        })
                        .or_else(|| selected.map(|label| Value::String(label.clone())))
                } else {
                    let text = answer
                        .custom
                        .as_deref()
                        .map(str::trim)
                        .filter(|text| !text.is_empty())
                        .or(selected.map(String::as_str))?;
                    Some(Value::String(text.to_string()))
                }
            }
        }
    }
}

fn label_of(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hook_output_resolves_accept_decline_and_cancel() {
        assert_eq!(
            hook_result(&json!({"action": "accept", "content": {"answer": "yes"}})),
            ElicitationResult::accept(json!({"answer": "yes"}))
        );
        assert_eq!(
            hook_result(&json!({"action": "decline"})),
            ElicitationResult::decline()
        );
        assert_eq!(
            hook_result(&json!({"action": "cancel"})),
            ElicitationResult::cancel()
        );
        assert_eq!(
            hook_result(&json!({"content": {"answer": "only"}})),
            ElicitationResult::accept(json!({"answer": "only"}))
        );
        assert_eq!(
            hook_result(&json!({"unexpected": true})),
            ElicitationResult::decline()
        );
    }

    #[test]
    fn form_answers_encode_by_schema_type() {
        let params = json!({
            "mode": "form",
            "message": "Need values",
            "requestedSchema": {
                "type": "object",
                "properties": {
                    "name": {"type": "string", "title": "Name"},
                    "count": {"type": "integer", "title": "Count"},
                    "choice": {"type": "string", "enum": ["a", "b"]}
                },
                "required": ["name"]
            }
        });
        let form = Form::parse(&params).unwrap();
        let questions = form.questions();
        assert_eq!(questions.len(), 3);
        let batch = UserAnswerBatch {
            answers: vec![
                UserAnswer {
                    id: "name".to_string(),
                    selected: Vec::new(),
                    custom: Some("hello".to_string()),
                },
                UserAnswer {
                    id: "count".to_string(),
                    selected: Vec::new(),
                    custom: Some("3".to_string()),
                },
                UserAnswer {
                    id: "choice".to_string(),
                    selected: vec!["b".to_string()],
                    custom: None,
                },
            ],
        };
        assert_eq!(
            form.encode(&batch),
            ElicitationResult::accept(json!({"name": "hello", "count": 3, "choice": "b"}))
        );
        let missing = UserAnswerBatch::default();
        assert_eq!(form.encode(&missing), ElicitationResult::decline());
    }
}
