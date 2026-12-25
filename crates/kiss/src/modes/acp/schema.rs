//! The messages of the Agent Client Protocol, version 1, as far as KISS uses
//! them.
//!
//! The types for requests have all members of the protocol in its order, also
//! those without a use here, because wrong parameters are answered with the
//! error text of `serde`, which names them. Members that the protocol reads
//! leniently are [`IgnoredAny`].

use serde::de::IgnoredAny;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use std::path::PathBuf;

// ----- requests -------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewSessionRequest {
    pub cwd: PathBuf,
    #[serde(default, deserialize_with = "null_as_empty")]
    _additional_directories: Vec<PathBuf>,
    #[serde(deserialize_with = "null_as_empty")]
    pub mcp_servers: Vec<McpServer>,
    #[serde(default)]
    _system_prompt: Option<SystemPrompt>,
    #[serde(default, rename = "_meta")]
    _meta: IgnoredAny,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoadSessionRequest {
    #[serde(deserialize_with = "null_as_empty")]
    pub mcp_servers: Vec<McpServer>,
    pub cwd: PathBuf,
    #[serde(default, deserialize_with = "null_as_empty")]
    _additional_directories: Vec<PathBuf>,
    pub session_id: String,
    #[serde(default)]
    _system_prompt: Option<SystemPrompt>,
    #[serde(default, rename = "_meta")]
    _meta: IgnoredAny,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResumeSessionRequest {
    pub session_id: String,
    pub cwd: PathBuf,
    #[serde(default, deserialize_with = "null_as_empty")]
    _additional_directories: Vec<PathBuf>,
    #[serde(default, deserialize_with = "null_as_empty")]
    pub mcp_servers: Vec<McpServer>,
    #[serde(default)]
    _system_prompt: Option<SystemPrompt>,
    #[serde(default, rename = "_meta")]
    _meta: IgnoredAny,
}

/// The parameters can be left out as a whole.
#[derive(Debug, Default, Deserialize)]
pub struct ListSessionsRequest {
    #[serde(default)]
    pub cwd: Option<PathBuf>,
    #[serde(default)]
    pub cursor: Option<String>,
    #[serde(default, rename = "_meta")]
    _meta: IgnoredAny,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteSessionRequest {
    pub session_id: String,
    #[serde(default, rename = "_meta")]
    _meta: IgnoredAny,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloseSessionRequest {
    pub session_id: String,
    #[serde(default, rename = "_meta")]
    _meta: IgnoredAny,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CancelNotification {
    pub session_id: String,
    #[serde(default, rename = "_meta")]
    _meta: IgnoredAny,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetSessionConfigOptionRequest {
    pub session_id: String,
    pub config_id: String,
    #[serde(flatten)]
    pub value: SessionConfigOptionValue,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SessionConfigOptionValue {
    Boolean {
        #[serde(rename = "value")]
        _value: bool,
    },
    #[serde(untagged, deserialize_with = "selected_value")]
    ValueId { value: String },
}

/// Refuses a value of the type `boolean`, which is a wrong boolean here.
fn selected_value<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    #[derive(Deserialize)]
    struct Selected {
        #[serde(default, rename = "type")]
        kind: Value,
        value: String,
    }
    let Selected { kind, value } = Selected::deserialize(deserializer)?;
    if kind == "boolean" {
        return Err(serde::de::Error::custom("expected a boolean config value"));
    }
    Ok(value)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptRequest {
    pub session_id: String,
    pub prompt: Vec<ContentBlock>,
    #[serde(default, rename = "_meta")]
    _meta: IgnoredAny,
}

/// KISS does not offer to change its system prompt, and only checks it.
#[derive(Debug, Deserialize)]
struct SystemPrompt {
    #[serde(rename = "mode")]
    _mode: SystemPromptMode,
    #[serde(rename = "content")]
    _content: Vec<ContentBlock>,
    #[serde(default, rename = "_meta")]
    _meta: IgnoredAny,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum SystemPromptMode {
    Other(#[expect(dead_code, reason = "only checked")] String),
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentBlock {
    Text(TextContent),
    Image(ImageContent),
    Audio(#[expect(dead_code, reason = "kiss takes no audio and only checks it")] AudioContent),
    ResourceLink(ResourceLink),
    Resource(EmbeddedResource),
}

#[derive(Debug, Deserialize)]
pub struct TextContent {
    #[serde(default, rename = "annotations")]
    _annotations: IgnoredAny,
    pub text: String,
    #[serde(default, rename = "_meta")]
    _meta: IgnoredAny,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageContent {
    #[serde(default, rename = "annotations")]
    _annotations: IgnoredAny,
    pub data: String,
    pub mime_type: String,
    #[serde(default, rename = "uri")]
    _uri: IgnoredAny,
    #[serde(default, rename = "_meta")]
    _meta: IgnoredAny,
}

#[derive(Debug, Deserialize)]
pub struct AudioContent {
    #[serde(default, rename = "annotations")]
    _annotations: IgnoredAny,
    #[serde(rename = "data")]
    _data: String,
    #[serde(rename = "mimeType")]
    _mime_type: String,
    #[serde(default, rename = "_meta")]
    _meta: IgnoredAny,
}

#[derive(Debug, Deserialize)]
pub struct ResourceLink {
    #[serde(default, rename = "annotations")]
    _annotations: IgnoredAny,
    #[serde(default, rename = "description")]
    _description: IgnoredAny,
    #[serde(default, rename = "mimeType")]
    _mime_type: IgnoredAny,
    pub name: String,
    #[serde(default, rename = "size")]
    _size: IgnoredAny,
    #[serde(default, rename = "title")]
    _title: IgnoredAny,
    pub uri: String,
    #[serde(default, rename = "_meta")]
    _meta: IgnoredAny,
}

#[derive(Debug, Deserialize)]
pub struct EmbeddedResource {
    #[serde(default, rename = "annotations")]
    _annotations: IgnoredAny,
    pub resource: EmbeddedResourceResource,
    #[serde(default, rename = "_meta")]
    _meta: IgnoredAny,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub enum EmbeddedResourceResource {
    Text(TextResourceContents),
    Blob(BlobResourceContents),
}

#[derive(Debug, Deserialize)]
pub struct TextResourceContents {
    #[serde(default, rename = "mimeType")]
    _mime_type: IgnoredAny,
    pub text: String,
    pub uri: String,
    #[serde(default, rename = "_meta")]
    _meta: IgnoredAny,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlobResourceContents {
    pub blob: String,
    #[serde(default, deserialize_with = "text_or_none")]
    pub mime_type: Option<String>,
    pub uri: String,
    #[serde(default, rename = "_meta")]
    _meta: IgnoredAny,
}

/// An MCP server that the client declares.
#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum McpServer {
    Http(McpServerUrl),
    Sse(McpServerUrl),
    #[serde(untagged, deserialize_with = "stdio_server")]
    Stdio(McpServerStdio),
}

#[derive(Debug, Deserialize)]
pub struct McpServerUrl {
    pub name: String,
    pub url: String,
    #[serde(deserialize_with = "null_as_empty")]
    pub headers: Vec<NamedValue>,
    #[serde(default, rename = "_meta")]
    _meta: IgnoredAny,
}

#[derive(Debug, Deserialize)]
pub struct McpServerStdio {
    pub name: String,
    pub command: PathBuf,
    #[serde(deserialize_with = "null_as_empty")]
    pub args: Vec<String>,
    #[serde(deserialize_with = "null_as_empty")]
    pub env: Vec<NamedValue>,
    #[serde(default, rename = "_meta")]
    _meta: IgnoredAny,
}

/// A variable of the environment, or an HTTP header.
#[derive(Debug, Deserialize)]
pub struct NamedValue {
    pub name: String,
    pub value: String,
    #[serde(default, rename = "_meta")]
    _meta: IgnoredAny,
}

/// Reads a server without a type, or with the type `stdio`.
fn stdio_server<'de, D: Deserializer<'de>>(deserializer: D) -> Result<McpServerStdio, D::Error> {
    #[derive(Deserialize)]
    struct Typed {
        #[serde(default = "stdio", rename = "type")]
        kind: Option<String>,
        #[serde(flatten)]
        server: McpServerStdio,
    }
    fn stdio() -> Option<String> {
        Some("stdio".into())
    }
    let Typed { kind, server } = Typed::deserialize(deserializer)?;
    if kind == stdio() {
        Ok(server)
    } else {
        Err(serde::de::Error::custom("expected stdio transport"))
    }
}

fn null_as_empty<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::deserialize(deserializer).map(Option::unwrap_or_default)
}

/// Reads a text, and takes any other value for none.
fn text_or_none<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    Ok(match Value::deserialize(deserializer)? {
        Value::String(text) => Some(text),
        _ => None,
    })
}

// ----- answers --------------------------------------------------------------

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionInfo {
    pub session_id: String,
    pub cwd: PathBuf,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    EndTurn,
    MaxTokens,
    Cancelled,
}

// ----- updates --------------------------------------------------------------

/// `session/update`
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionNotification<'a> {
    pub session_id: &'a str,
    pub update: SessionUpdate<'a>,
}

#[derive(Debug, Serialize)]
#[serde(tag = "sessionUpdate", rename_all = "snake_case")]
pub enum SessionUpdate<'a> {
    UserMessageChunk {
        content: Content<'a>,
    },
    AgentMessageChunk {
        content: Content<'a>,
    },
    AgentThoughtChunk {
        content: Content<'a>,
    },
    #[serde(rename_all = "camelCase")]
    ToolCall {
        tool_call_id: &'a str,
        title: &'a str,
        #[serde(skip_serializing_if = "ToolKind::is_other")]
        kind: ToolKind,
    },
    ToolCallUpdate(ToolCallUpdate<'a>),
    UsageUpdate {
        used: u64,
        size: u64,
    },
}

/// The members that change.
#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCallUpdate<'a> {
    pub tool_call_id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<ToolKind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<ToolCallStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<Vec<ToolCallContent<'a>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locations: Option<Vec<ToolCallLocation>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raw_input: Option<&'a Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raw_output: Option<&'a Value>,
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Content<'a> {
    Text {
        text: &'a str,
    },
    #[serde(rename_all = "camelCase")]
    Image {
        data: &'a str,
        mime_type: &'a str,
    },
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToolCallContent<'a> {
    Content { content: Content<'a> },
    Diff(Diff),
}

/// The change that a tool made to a file.
#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Diff {
    pub path: PathBuf,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub old_text: Option<String>,
    pub new_text: String,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct ToolCallLocation {
    pub path: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolKind {
    Read,
    Edit,
    Search,
    Execute,
    Fetch,
    Other,
}

impl ToolKind {
    /// `other` is the default of the protocol, which a tool call leaves out.
    fn is_other(&self) -> bool {
        *self == Self::Other
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolCallStatus {
    InProgress,
    Completed,
    Failed,
}
