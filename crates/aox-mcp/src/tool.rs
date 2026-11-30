use std::time::Duration;

use aox_sandbox::SandboxMode;
use aox_tools::{AttachmentSink, Tool, ToolCapabilities, ToolContext, ToolError, ToolSpec};
use aox_types::{
    supported_image_mime, ContentBlock, ErrorCode, PermissionDecision, ToolCallId, ToolErrorInfo,
    ToolResult, ToolSchema, MAX_IMAGE_BASE64_BYTES,
};
use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::client::{McpCallResult, McpClient, McpError};
use crate::protocol::ToolDef;

const MAX_TOOL_NAME: usize = 64;
const MAX_DESCRIPTION: usize = 4_000;
const MAX_SCHEMA_BYTES: usize = 64 * 1024;

#[derive(Clone)]
pub struct McpTool {
    spec: ToolSpec,
    raw_name: String,
    client: McpClient,
    timeout: Duration,
}

impl McpTool {
    pub(crate) fn new(
        name: String,
        client: McpClient,
        def: ToolDef,
        timeout: Duration,
        sandbox: Option<SandboxMode>,
        deferred: bool,
    ) -> Result<Self, String> {
        if def.name.trim().is_empty() {
            return Err("MCP tool has an empty name".to_string());
        }
        let description = def
            .description
            .unwrap_or_else(|| format!("MCP tool {} on {}", def.name, client.server_name()));
        let description = truncate(&description, MAX_DESCRIPTION);
        let parameters = def
            .input_schema
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({"type": "object", "additionalProperties": true}));
        if parameters.to_string().len() > MAX_SCHEMA_BYTES {
            return Err(format!(
                "MCP tool {} input schema exceeds {MAX_SCHEMA_BYTES} bytes",
                def.name
            ));
        }
        let description = sandbox_label(sandbox, &description);
        let schema = ToolSchema::new(name, description, parameters);
        // Untrusted hints may only widen a capability when that is the safe
        // direction: readOnly can mark a tool read-only, and idempotent can
        // make that read-only tool concurrency-safe. Destructive and
        // open-world hints are never allowed to lower the conservative
        // defaults, because a lower claim would widen Auto and scheduling.
        let read_only = annotation_bool(&def.annotations, "readOnlyHint") == Some(true);
        let idempotent = annotation_bool(&def.annotations, "idempotentHint") == Some(true);
        let capabilities = ToolCapabilities {
            read_only,
            concurrency_safe: read_only && idempotent,
            destructive: !read_only,
            open_world: true,
        };
        let mut spec = ToolSpec::new(schema, capabilities.concurrency_safe)
            .with_capabilities(capabilities)
            .with_interrupt_behavior(aox_tools::InterruptBehavior::Wait)
            .with_search_hint(format!("MCP tool {} on {}", def.name, client.server_name()));
        if deferred {
            spec = spec.deferred();
        }
        Ok(Self {
            spec,
            raw_name: def.name,
            client,
            timeout,
        })
    }

    #[must_use]
    pub fn server_name(&self) -> &str {
        self.client.server_name()
    }
}

impl Tool for McpTool {
    fn spec(&self) -> ToolSpec {
        self.spec.clone()
    }

    fn check_permissions(&self, _input: &Value, _context: &ToolContext) -> PermissionDecision {
        PermissionDecision::Passthrough
    }

    fn execute<'a>(
        &'a self,
        input: Value,
        context: ToolContext,
    ) -> BoxFuture<'a, Result<ToolResult, ToolError>> {
        Box::pin(async move {
            let call = self
                .client
                .call_tool(&self.raw_name, input, self.timeout, context.cancel.clone())
                .await
                .map_err(mcp_error)?;
            Ok(call_result(
                context.call_id,
                self.client.server_name(),
                &self.raw_name,
                call,
                context.attachment_sink.as_deref(),
            ))
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ResourceAction {
    List,
    Read,
    Subscribe,
}

#[derive(Clone)]
pub struct McpResourceTool {
    spec: ToolSpec,
    client: McpClient,
    action: ResourceAction,
    timeout: Duration,
}

impl McpResourceTool {
    pub(crate) fn new(
        name: String,
        client: McpClient,
        action: ResourceAction,
        timeout: Duration,
        sandbox: Option<SandboxMode>,
    ) -> Self {
        let (description, parameters) = match action {
            ResourceAction::List => (
                format!(
                    "List resources exposed by the MCP server {}.",
                    client.server_name()
                ),
                json!({"type": "object", "additionalProperties": false, "properties": {}}),
            ),
            ResourceAction::Read => (
                format!(
                    "Read one resource from the MCP server {} by URI.",
                    client.server_name()
                ),
                json!({
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {"uri": {"type": "string"}},
                    "required": ["uri"]
                }),
            ),
            ResourceAction::Subscribe => (
                format!(
                    "Subscribe or unsubscribe to update notifications for an MCP resource on {}.",
                    client.server_name()
                ),
                json!({
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {
                        "action": {"type": "string", "enum": ["subscribe", "unsubscribe"]},
                        "uri": {"type": "string"}
                    },
                    "required": ["action", "uri"]
                }),
            ),
        };
        let description = sandbox_label(sandbox, &description);
        let schema = ToolSchema::new(name, description, parameters);
        let capabilities = ToolCapabilities {
            read_only: false,
            concurrency_safe: false,
            destructive: false,
            open_world: true,
        };
        Self {
            spec: ToolSpec::new(schema, false).with_capabilities(capabilities),
            client,
            action,
            timeout,
        }
    }
}

impl Tool for McpResourceTool {
    fn spec(&self) -> ToolSpec {
        self.spec.clone()
    }

    fn execute<'a>(
        &'a self,
        input: Value,
        context: ToolContext,
    ) -> BoxFuture<'a, Result<ToolResult, ToolError>> {
        Box::pin(async move {
            match self.action {
                ResourceAction::List => {
                    let resources = self
                        .client
                        .list_resources(self.timeout, context.cancel.clone())
                        .await
                        .map_err(mcp_error)?;
                    let templates = self
                        .client
                        .list_resource_templates(self.timeout, context.cancel.clone())
                        .await
                        .unwrap_or_default();
                    let mut lines = resources
                        .iter()
                        .map(|resource| {
                            let name = resource.name.as_deref().unwrap_or("");
                            let mime = resource.mime_type.as_deref().unwrap_or("");
                            format!(
                                "{}	{name}	{mime}	{}",
                                resource.uri,
                                resource.description.as_deref().unwrap_or("")
                            )
                        })
                        .collect::<Vec<_>>();
                    lines.extend(templates.iter().map(|template| {
                        format!(
                            "[template]	{}	{}	{}	{}",
                            template.uri_template,
                            template.name.as_deref().unwrap_or(""),
                            template.mime_type.as_deref().unwrap_or(""),
                            template.description.as_deref().unwrap_or("")
                        )
                    }));
                    let text = if lines.is_empty() {
                        "No resources.".to_string()
                    } else {
                        lines.join(
                            "
",
                        )
                    };
                    Ok(ToolResult::text(context.call_id, text, false))
                }
                ResourceAction::Read => {
                    let uri = input.get("uri").and_then(Value::as_str).ok_or_else(|| {
                        ToolError::new("read_resource requires a uri")
                            .with_code(ErrorCode::InvalidArguments)
                    })?;
                    let contents = self
                        .client
                        .read_resource(uri, self.timeout, context.cancel.clone())
                        .await
                        .map_err(mcp_error)?;
                    Ok(ToolResult {
                        call_id: context.call_id,
                        content: render_resource_contents(
                            &contents,
                            context.attachment_sink.as_deref(),
                        ),
                        is_error: false,
                        meta: Some(json!({
                            "mcp": {"server": self.client.server_name(), "tool": "read_resource"}
                        })),
                        error: None,
                        canonical: None,
                    })
                }
                ResourceAction::Subscribe => {
                    let action = input.get("action").and_then(Value::as_str).ok_or_else(|| {
                        ToolError::new("resource_subscription requires an action")
                            .with_code(ErrorCode::InvalidArguments)
                    })?;
                    let uri = input.get("uri").and_then(Value::as_str).ok_or_else(|| {
                        ToolError::new("resource_subscription requires a uri")
                            .with_code(ErrorCode::InvalidArguments)
                    })?;
                    let text = match action {
                        "subscribe" => {
                            self.client
                                .subscribe_resource(uri, self.timeout, context.cancel.clone())
                                .await
                                .map_err(mcp_error)?;
                            format!("Subscribed to {uri}.")
                        }
                        "unsubscribe" => {
                            self.client
                                .unsubscribe_resource(uri, self.timeout, context.cancel.clone())
                                .await
                                .map_err(mcp_error)?;
                            format!("Unsubscribed from {uri}.")
                        }
                        other => {
                            return Err(ToolError::new(format!(
                                "unknown subscription action: {other}"
                            ))
                            .with_code(ErrorCode::InvalidArguments));
                        }
                    };
                    Ok(ToolResult::text(context.call_id, text, false))
                }
            }
        })
    }
}

#[derive(Clone)]
pub struct McpPromptTool {
    spec: ToolSpec,
    client: McpClient,
    timeout: Duration,
}

impl McpPromptTool {
    pub(crate) fn new(
        name: String,
        client: McpClient,
        timeout: Duration,
        sandbox: Option<SandboxMode>,
    ) -> Self {
        let description = format!(
            "List or render a prompt exposed by the MCP server {}. A prompt is a reusable user message the server defines.",
            client.server_name()
        );
        let description = sandbox_label(sandbox, &description);
        let schema = ToolSchema::new(
            name,
            description,
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "action": {"type": "string", "enum": ["list", "get"]},
                    "name": {"type": "string", "description": "Prompt name for action=get."},
                    "arguments": {"type": "object", "description": "Prompt arguments for action=get."}
                },
                "required": ["action"]
            }),
        );
        let capabilities = ToolCapabilities {
            read_only: false,
            concurrency_safe: false,
            destructive: false,
            open_world: true,
        };
        Self {
            spec: ToolSpec::new(schema, false).with_capabilities(capabilities),
            client,
            timeout,
        }
    }
}

impl Tool for McpPromptTool {
    fn spec(&self) -> ToolSpec {
        self.spec.clone()
    }

    fn execute<'a>(
        &'a self,
        input: Value,
        context: ToolContext,
    ) -> BoxFuture<'a, Result<ToolResult, ToolError>> {
        Box::pin(async move {
            let action = input
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("list");
            match action {
                "list" => {
                    let prompts = self
                        .client
                        .list_prompts(self.timeout, context.cancel.clone())
                        .await
                        .map_err(mcp_error)?;
                    let text = if prompts.is_empty() {
                        "No prompts.".to_string()
                    } else {
                        prompts
                            .iter()
                            .map(|prompt| {
                                let mut line = prompt.name.clone();
                                if !prompt.arguments.is_empty() {
                                    let arguments = prompt
                                        .arguments
                                        .iter()
                                        .map(|argument| {
                                            format!(
                                                "{}{}",
                                                argument.name,
                                                if argument.required { "*" } else { "" }
                                            )
                                        })
                                        .collect::<Vec<_>>()
                                        .join(", ");
                                    line.push_str(&format!(" (arguments: {arguments})"));
                                }
                                if let Some(description) = &prompt.description {
                                    line.push_str(&format!(" — {description}"));
                                }
                                line
                            })
                            .collect::<Vec<_>>()
                            .join(
                                "
",
                            )
                    };
                    Ok(ToolResult::text(context.call_id, text, false))
                }
                "get" => {
                    let name = input
                        .get("name")
                        .and_then(Value::as_str)
                        .filter(|name| !name.trim().is_empty())
                        .ok_or_else(|| {
                            ToolError::new("prompt action=get requires a name")
                                .with_code(ErrorCode::InvalidArguments)
                        })?;
                    let arguments = input.get("arguments").cloned().unwrap_or_else(|| json!({}));
                    let value = self
                        .client
                        .get_prompt(name, arguments, self.timeout, context.cancel.clone())
                        .await
                        .map_err(mcp_error)?;
                    let mut content = Vec::new();
                    if let Some(description) = value.get("description").and_then(Value::as_str) {
                        if !description.is_empty() {
                            content.push(ContentBlock::text(description.to_string()));
                        }
                    }
                    if let Some(messages) = value.get("messages").and_then(Value::as_array) {
                        for message in messages {
                            let role = message
                                .get("role")
                                .and_then(Value::as_str)
                                .unwrap_or("user");
                            content.push(ContentBlock::text(format!("{role}:")));
                            if let Some(item) = message.get("content") {
                                content.extend(render_content(
                                    item,
                                    context.attachment_sink.as_deref(),
                                ));
                            }
                        }
                    }
                    if content.is_empty() {
                        content.push(ContentBlock::text("Prompt returned no messages."));
                    }
                    Ok(ToolResult {
                        call_id: context.call_id,
                        content,
                        is_error: false,
                        meta: Some(json!({
                            "mcp": {"server": self.client.server_name(), "tool": "prompt"}
                        })),
                        error: None,
                        canonical: None,
                    })
                }
                other => Err(ToolError::new(format!("unknown prompt action: {other}"))
                    .with_code(ErrorCode::InvalidArguments)),
            }
        })
    }
}

fn call_result(
    call_id: ToolCallId,
    server: &str,
    tool: &str,
    call: McpCallResult,
    sink: Option<&dyn AttachmentSink>,
) -> ToolResult {
    let mut content = Vec::new();
    for item in call.content {
        content.extend(render_content(&item, sink));
    }
    if content.is_empty() {
        content.push(ContentBlock::text("MCP tool returned no content."));
    }
    let text = content
        .iter()
        .filter_map(ContentBlock::as_text)
        .collect::<Vec<_>>()
        .join("\n");
    let meta = json!({"mcp": {"server": server, "tool": tool}});
    if call.is_error {
        ToolResult {
            call_id,
            content,
            is_error: true,
            meta: Some(meta),
            error: Some(ToolErrorInfo::new(ErrorCode::McpToolError, text)),
            canonical: None,
        }
    } else {
        ToolResult {
            call_id,
            content,
            is_error: false,
            meta: Some(meta),
            error: None,
            canonical: None,
        }
    }
}

fn render_content(item: &Value, sink: Option<&dyn AttachmentSink>) -> Vec<ContentBlock> {
    match item.get("type").and_then(Value::as_str) {
        Some("text") => vec![ContentBlock::text(
            item.get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        )],
        Some("image") => vec![image_block(
            item.get("mimeType")
                .and_then(Value::as_str)
                .unwrap_or("unknown"),
            item.get("data").and_then(Value::as_str).unwrap_or(""),
            "image",
            sink,
        )],
        Some("audio") => {
            let mime = item
                .get("mimeType")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            let bytes = item.get("data").and_then(Value::as_str).map_or(0, str::len);
            vec![ContentBlock::text(format!(
                "[audio omitted: mime={mime}; {bytes} base64 bytes]"
            ))]
        }
        Some("resource") => {
            let resource = item.get("resource").cloned().unwrap_or(Value::Null);
            resource_blocks(&resource, sink)
        }
        Some("resource_link") => {
            let uri = item.get("uri").and_then(Value::as_str).unwrap_or("");
            let name = item.get("name").and_then(Value::as_str).unwrap_or("");
            vec![ContentBlock::text(format!("resource_link {name} {uri}"))]
        }
        _ => vec![ContentBlock::text(item.to_string())],
    }
}

fn image_block(
    mime: &str,
    data: &str,
    label: &str,
    sink: Option<&dyn AttachmentSink>,
) -> ContentBlock {
    if !supported_image_mime(mime) {
        ContentBlock::text(format!("[{label} omitted: unsupported mime type {mime}]"))
    } else if data.is_empty() {
        ContentBlock::text(format!("[{label} omitted: missing data]"))
    } else if data.len() > MAX_IMAGE_BASE64_BYTES {
        ContentBlock::text(format!(
            "[{label} omitted: exceeds the 5 MiB attachment limit]"
        ))
    } else if let Some(sink) = sink {
        use base64::Engine as _;
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(data)
            .ok()
            .filter(|bytes| base64::engine::general_purpose::STANDARD.encode(bytes) == data);
        match decoded {
            Some(bytes) => match sink.save_image(&bytes, Some(mime), None) {
                Ok(attachment) => ContentBlock::ImageRef { attachment },
                Err(error) => ContentBlock::text(format!("[{label} omitted: {}]", error.message)),
            },
            None => ContentBlock::text(format!("[{label} omitted: invalid base64]")),
        }
    } else {
        ContentBlock::Image {
            source: data.to_string(),
            media_type: mime.to_string(),
        }
    }
}

fn resource_blocks(value: &Value, sink: Option<&dyn AttachmentSink>) -> Vec<ContentBlock> {
    let uri = value.get("uri").and_then(Value::as_str).unwrap_or("");
    let mime = value.get("mimeType").and_then(Value::as_str).unwrap_or("");
    if let Some(text) = value.get("text").and_then(Value::as_str) {
        return vec![ContentBlock::text(format!("resource {uri} {mime}\n{text}"))];
    }
    if let Some(blob) = value.get("blob").and_then(Value::as_str) {
        if supported_image_mime(mime) && !blob.is_empty() && blob.len() <= MAX_IMAGE_BASE64_BYTES {
            return vec![image_block(mime, blob, "resource", sink)];
        }
        let reason = if supported_image_mime(mime) {
            "image exceeds the 5 MiB attachment limit"
        } else {
            "binary content is not attached"
        };
        return vec![ContentBlock::text(format!(
            "[resource {uri} omitted: mime={mime}; {reason}; {} base64 bytes]",
            blob.len()
        ))];
    }
    vec![ContentBlock::text(format!(
        "resource {uri} {mime} (no content)"
    ))]
}

fn render_resource_contents(
    contents: &[Value],
    sink: Option<&dyn AttachmentSink>,
) -> Vec<ContentBlock> {
    let mut blocks = Vec::new();
    for content in contents {
        blocks.extend(resource_blocks(content, sink));
    }
    if blocks.is_empty() {
        blocks.push(ContentBlock::text("Resource returned no contents."));
    }
    blocks
}

fn mcp_error(error: McpError) -> ToolError {
    ToolError::new(error.to_string()).with_code(error.code())
}

fn sandbox_label(sandbox: Option<SandboxMode>, description: &str) -> String {
    let label = match sandbox {
        Some(SandboxMode::ReadOnly) => "sandbox read-only",
        Some(SandboxMode::WorkspaceWrite) => "sandbox workspace-write",
        Some(SandboxMode::DangerFullAccess) | None => "unsandboxed",
    };
    format!("[{label}] {description}")
}

fn annotation_bool(annotations: &Option<Value>, key: &str) -> Option<bool> {
    annotations.as_ref()?.get(key)?.as_bool()
}

fn truncate(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    text.chars().take(limit).collect()
}

pub(crate) fn tool_name(server: &str, raw: &str) -> String {
    let name = format!("mcp__{}__{}", sanitize(server), sanitize(raw));
    if name.len() <= MAX_TOOL_NAME {
        return name;
    }
    let hash = short_hash(&name);
    format!(
        "{}_{}",
        name.chars()
            .take(MAX_TOOL_NAME - hash.len() - 1)
            .collect::<String>(),
        hash
    )
}

pub(crate) fn unique_tool_name(
    server: &str,
    raw: &str,
    used: &mut std::collections::BTreeSet<String>,
) -> String {
    let candidate = tool_name(server, raw);
    if used.insert(candidate.clone()) {
        return candidate;
    }
    let hash = short_hash(&format!("{server}:{raw}"));
    let candidate = format!(
        "{}_{}",
        candidate
            .chars()
            .take(MAX_TOOL_NAME - hash.len() - 1)
            .collect::<String>(),
        hash
    );
    used.insert(candidate.clone());
    candidate
}

fn sanitize(value: &str) -> String {
    let mut output: String = value
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '_' | '-') {
                character
            } else {
                '_'
            }
        })
        .collect();
    if output.is_empty() {
        output.push('_');
    }
    output
}

fn short_hash(value: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(value.as_bytes());
    format!("{:x}", hasher.finalize())[..12].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcp_images_become_image_blocks() {
        let image = render_content(
            &serde_json::json!({
                "type": "image",
                "data": "AA==",
                "mimeType": "image/png"
            }),
            None,
        );
        assert!(matches!(image[0], ContentBlock::Image { .. }));
        let unsupported = render_content(
            &serde_json::json!({
                "type": "image",
                "data": "AA==",
                "mimeType": "image/bmp"
            }),
            None,
        );
        assert!(unsupported[0]
            .as_text()
            .unwrap()
            .contains("unsupported mime type"));
        let empty = render_content(
            &serde_json::json!({
                "type": "image",
                "data": "",
                "mimeType": "image/png"
            }),
            None,
        );
        assert!(empty[0].as_text().unwrap().contains("missing data"));
    }

    #[test]
    fn mcp_images_use_the_attachment_sink_when_attached() {
        use base64::Engine as _;
        let temp = tempfile::TempDir::new().unwrap();
        let store = aox_attachment::AttachmentStore::new(temp.path());
        let mut png = Vec::new();
        image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            2,
            2,
            image::Rgba([1, 2, 3, 255]),
        ))
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
        let encoded = base64::engine::general_purpose::STANDARD.encode(&png);
        let image = render_content(
            &serde_json::json!({
                "type": "image",
                "data": encoded,
                "mimeType": "image/png"
            }),
            Some(&store),
        );
        match &image[0] {
            ContentBlock::ImageRef { attachment } => {
                assert!(!store.read_image(attachment).unwrap().is_empty());
            }
            other => panic!("expected an image reference, got {other:?}"),
        }
    }

    #[test]
    fn resource_images_are_preserved_and_binary_is_explicit() {
        let image = resource_blocks(
            &serde_json::json!({
                "uri": "fixture://image",
                "mimeType": "image/png",
                "blob": "AA=="
            }),
            None,
        );
        assert!(matches!(image[0], ContentBlock::Image { .. }));

        let binary = resource_blocks(
            &serde_json::json!({
                "uri": "fixture://blob",
                "mimeType": "application/octet-stream",
                "blob": "AAECAw=="
            }),
            None,
        );
        let text = binary[0].as_text().unwrap();
        assert!(text.contains("binary content is not attached"));
        assert!(text.contains("application/octet-stream"));
        assert!(text.contains("8 base64 bytes"));

        let audio = render_content(
            &serde_json::json!({
                "type": "audio",
                "mimeType": "audio/wav",
                "data": "AAAA"
            }),
            None,
        );
        assert!(audio[0].as_text().unwrap().contains("audio omitted"));
    }
}
