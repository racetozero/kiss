//! One compact agent tool that proxies all configured MCP servers.

use crate::manager::McpManager;
use crate::results::ContentBlock as McpContent;
use anyhow::{Context as _, Result, bail};
use kiss_agent::tool::{AgentTool, ExecutionMode, ToolResult, ToolUpdateSink};
use kiss_ai::ContentBlock as KissContent;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
pub struct McpTool {
    manager: McpManager,
}

impl McpTool {
    pub fn new(manager: McpManager) -> Self {
        Self { manager }
    }

    pub fn manager(&self) -> &McpManager {
        &self.manager
    }
}

#[async_trait::async_trait]
impl AgentTool for McpTool {
    fn name(&self) -> &str {
        "mcp"
    }

    fn label(&self) -> &str {
        "MCP"
    }

    fn description(&self) -> String {
        let mut description = "Find and use tools, resources, and prompts from configured MCP servers. Start with search or list. Use describe before a tool call when you do not know its input schema.".to_string();
        // Configuration is fixed for the session, so the description stays
        // stable for the prompt cache.
        for (name, server) in &self.manager.config().config.mcp_servers {
            // The first line, skipping a heading line that ends in `:`
            // ("Azure MCP server usage rules:") when a line follows, as Pi.
            if let Some(text) = server.description.as_deref().and_then(|text| {
                let mut lines = text.lines().map(str::trim);
                lines
                    .clone()
                    .find(|line| !line.is_empty() && !line.ends_with(':'))
                    .or_else(|| lines.next())
            }) && !server.disabled
                && !text.is_empty()
            {
                description.push_str(&format!("\nServer `{name}`: {text}"));
            }
        }
        description
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["status", "list", "search", "describe", "call", "resources", "read_resource", "prompts", "get_prompt"],
                    "description": "The MCP operation."
                },
                "server": {"type": "string", "description": "The configured MCP server name."},
                "name": {"type": "string", "description": "The tool or prompt name."},
                "query": {"type": "string", "description": "Text used to search tool names and descriptions."},
                "uri": {"type": "string", "description": "The resource URI."},
                "arguments": {"type": "object", "description": "Arguments for a tool or prompt."}
            },
            "required": ["action"],
            "additionalProperties": false
        })
    }

    fn execution_mode(&self) -> ExecutionMode {
        ExecutionMode::Parallel
    }

    async fn execute(
        &self,
        _tool_call_id: &str,
        args: Value,
        cancel: CancellationToken,
        _on_update: Option<ToolUpdateSink>,
    ) -> Result<ToolResult> {
        let action = required_string(&args, "action")?;
        match action {
            "status" => json_result(self.manager.status().await),
            "list" => json_result(
                self.manager
                    .list_tools(optional_string(&args, "server"), &cancel)
                    .await?,
            ),
            "search" => json_result(
                self.manager
                    .search_tools(
                        required_string(&args, "query")?,
                        optional_string(&args, "server"),
                        &cancel,
                    )
                    .await?,
            ),
            "describe" => json_result(
                self.manager
                    .describe_tool(
                        required_string(&args, "server")?,
                        required_string(&args, "name")?,
                        &cancel,
                    )
                    .await?,
            ),
            "call" => {
                let server = required_string(&args, "server")?;
                let name = required_string(&args, "name")?;
                let result = self
                    .manager
                    .call_tool(
                        server,
                        name,
                        args.get("arguments").cloned().unwrap_or(Value::Null),
                        &cancel,
                    )
                    .await?;
                let is_error = result.is_error.unwrap_or(false);
                let details = json!({
                    "action": action,
                    "server": server,
                    "name": name,
                    "isError": is_error,
                    "structuredContent": result.structured_content,
                    "meta": result.meta,
                });
                let content = convert_content(result.content)?;
                Ok(ToolResult {
                    content,
                    details,
                    is_error,
                    ..Default::default()
                })
            }
            "resources" => json_result(
                self.manager
                    .list_resources(required_string(&args, "server")?, &cancel)
                    .await?,
            ),
            "read_resource" => json_result(
                self.manager
                    .read_resource(
                        required_string(&args, "server")?,
                        required_string(&args, "uri")?,
                        &cancel,
                    )
                    .await?,
            ),
            "prompts" => json_result(
                self.manager
                    .list_prompts(required_string(&args, "server")?, &cancel)
                    .await?,
            ),
            "get_prompt" => json_result(
                self.manager
                    .get_prompt(
                        required_string(&args, "server")?,
                        required_string(&args, "name")?,
                        args.get("arguments").cloned().unwrap_or(Value::Null),
                        &cancel,
                    )
                    .await?,
            ),
            _ => bail!("unknown MCP action `{action}`"),
        }
    }
}

fn required_string<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .with_context(|| format!("MCP action needs `{key}`"))
}

fn optional_string<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
}

fn json_result(value: impl serde::Serialize) -> Result<ToolResult> {
    let details = serde_json::to_value(&value)?;
    let text = serde_json::to_string_pretty(&value)?;
    Ok(ToolResult {
        content: vec![KissContent::text(limit_text(text))],
        details,
        ..Default::default()
    })
}

fn convert_content(content: Vec<McpContent>) -> Result<Vec<KissContent>> {
    let mut converted = Vec::with_capacity(content.len());
    for block in content {
        match block {
            McpContent::Text(text) => converted.push(KissContent::text(limit_text(text.text))),
            // Screenshots from large displays are often over the size
            // that providers accept.
            McpContent::Image(image) => {
                converted.push(match kiss_ai::images::fit_base64_image(&image.data) {
                    Some(fitted) => KissContent::Image {
                        data: fitted.0.clone(),
                        mime_type: fitted.1.into(),
                    },
                    None => KissContent::Image {
                        data: image.data,
                        mime_type: image.mime_type,
                    },
                })
            }
            McpContent::Audio(audio) => converted.push(KissContent::text(format!(
                "[MCP audio content: {}; {} base64 bytes]",
                audio.mime_type,
                audio.data.len()
            ))),
            McpContent::Resource(mut resource) => {
                // The model reads this text, so show the number as the server
                // wrote it, without the digits that `f32` adds.
                if let Some(priority) = resource
                    .get_mut("annotations")
                    .and_then(|annotations| annotations.get_mut("priority"))
                    && let Some(number) = priority.as_f64()
                {
                    *priority = serde_json::from_str(&format!("{:?}", number as f32))?;
                }
                converted.push(KissContent::text(limit_text(serde_json::to_string_pretty(
                    &resource,
                )?)));
            }
            McpContent::ResourceLink { uri, name } => {
                converted.push(KissContent::text(format!("MCP resource: {name} ({uri})")));
            }
        }
    }
    if converted.is_empty() {
        converted.push(KissContent::text("MCP tool completed with no content."));
    }
    Ok(converted)
}

fn limit_text(text: String) -> String {
    kiss_agent::tools::truncate::limit_external_text(text, "MCP")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_limit_keeps_utf8_valid() {
        let text = "é".repeat(kiss_agent::tools::truncate::EXTERNAL_MAX_BYTES);
        let limited = limit_text(text);
        assert!(limited.is_char_boundary(limited.len()));
        assert!(limited.contains("truncated"));
    }

    #[test]
    fn blocks_become_text_and_images() {
        let (_, result) = crate::results::read(json!({"content": [
            {"type": "image", "data": "not an image", "mimeType": "image/x"},
            {"type": "audio", "data": "AAAA", "mimeType": "audio/wav"},
            {"type": "resource_link", "uri": "file:///a", "name": "a"},
            {"type": "resource", "resource": {"text": "t", "uri": "x:y"}, "annotations": {"priority": 0.8}},
        ]}));
        let result: crate::CallToolResult = serde_json::from_value(result).unwrap();
        let mut blocks = convert_content(result.content).unwrap();
        assert!(matches!(
            blocks.remove(0),
            KissContent::Image { data, mime_type } if data == "not an image" && mime_type == "image/x"
        ));
        let texts: Vec<&str> = blocks
            .iter()
            .map(|block| match block {
                KissContent::Text { text, .. } => text.as_str(),
                other => panic!("expected a text, got {other:?}"),
            })
            .collect();
        assert_eq!(
            texts,
            [
                "[MCP audio content: audio/wav; 4 base64 bytes]",
                "MCP resource: a (file:///a)",
                "{\n  \"resource\": {\n    \"uri\": \"x:y\",\n    \"text\": \"t\"\n  },\n  \"annotations\": {\n    \"priority\": 0.8\n  }\n}",
            ]
        );
    }

    #[test]
    fn required_values_are_checked() {
        let input = json!({"action": "search", "query": "files"});
        assert_eq!(required_string(&input, "action").unwrap(), "search");
        assert_eq!(required_string(&input, "query").unwrap(), "files");
    }
}
