//! The small Cursor Agent Protobuf surface that KISS uses.
//!
//! Cursor's full private schema is much larger. Protobuf field numbers make
//! this subset forward compatible: Prost skips every field that is not listed
//! here.

use prost::{Message, Oneof};
use std::collections::HashMap;

pub const MAX_FRAME_BYTES: usize = 32 * 1024 * 1024;
pub const END_STREAM_FLAG: u8 = 0x02;

pub fn frame(message: &impl Message) -> Vec<u8> {
    frame_bytes(&message.encode_to_vec())
}

pub fn frame_bytes(message: &[u8]) -> Vec<u8> {
    let mut output = Vec::with_capacity(message.len() + 5);
    output.push(0);
    output.extend_from_slice(&(message.len() as u32).to_be_bytes());
    output.extend_from_slice(message);
    output
}

#[derive(Default)]
pub struct FrameDecoder {
    pending: Vec<u8>,
}

impl FrameDecoder {
    pub fn push(&mut self, bytes: &[u8]) -> anyhow::Result<Vec<(u8, Vec<u8>)>> {
        self.pending.extend_from_slice(bytes);
        let mut frames = Vec::new();
        let mut consumed = 0;
        loop {
            let pending = &self.pending[consumed..];
            if pending.len() < 5 {
                break;
            }
            let length = u32::from_be_bytes(pending[1..5].try_into().unwrap()) as usize;
            if length > MAX_FRAME_BYTES {
                self.pending.drain(..consumed);
                anyhow::bail!(
                    "Cursor sent a frame of {length} bytes. Frames must be at most {MAX_FRAME_BYTES} bytes. Reduce the response size and try again."
                );
            }
            if pending.len() < length + 5 {
                break;
            }
            let flags = pending[0];
            let payload = pending[5..length + 5].to_vec();
            consumed += length + 5;
            frames.push((flags, payload));
        }
        self.pending.drain(..consumed);
        Ok(frames)
    }
}

#[derive(Clone, PartialEq, Message)]
pub struct BidiRequestId {
    #[prost(string, tag = "1")]
    pub request_id: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct BidiAppendRequest {
    #[prost(message, optional, tag = "2")]
    pub request_id: Option<BidiRequestId>,
    #[prost(int64, tag = "3")]
    pub append_seqno: i64,
    #[prost(bytes = "vec", tag = "4")]
    pub data_binary: Vec<u8>,
}

#[derive(Clone, PartialEq, Message)]
pub struct AgentClientMessage {
    #[prost(oneof = "agent_client_message::Message", tags = "1, 2, 3, 5, 6, 7")]
    pub message: Option<agent_client_message::Message>,
}

pub mod agent_client_message {
    use super::*;

    #[derive(Clone, PartialEq, Oneof)]
    pub enum Message {
        #[prost(message, boxed, tag = "1")]
        RunRequest(Box<AgentRunRequest>),
        #[prost(message, tag = "2")]
        ExecClientMessage(ExecClientMessage),
        #[prost(message, tag = "3")]
        KvClientMessage(KvClientMessage),
        #[prost(message, tag = "5")]
        ExecClientControlMessage(ExecClientControlMessage),
        #[prost(message, tag = "6")]
        InteractionResponse(InteractionResponse),
        #[prost(message, tag = "7")]
        ClientHeartbeat(ClientHeartbeat),
    }
}

#[derive(Clone, PartialEq, Message)]
pub struct AgentRunRequest {
    #[prost(message, optional, tag = "1")]
    pub conversation_state: Option<ConversationStateStructure>,
    #[prost(message, optional, tag = "2")]
    pub action: Option<ConversationAction>,
    #[prost(message, optional, tag = "3")]
    pub model_details: Option<ModelDetails>,
    #[prost(message, optional, tag = "4")]
    pub mcp_tools: Option<McpTools>,
    #[prost(string, optional, tag = "5")]
    pub conversation_id: Option<String>,
    #[prost(string, optional, tag = "8")]
    pub custom_system_prompt: Option<String>,
    #[prost(message, optional, tag = "9")]
    pub requested_model: Option<RequestedModel>,
}

#[derive(Clone, PartialEq, Message)]
pub struct ConversationStateStructure {
    #[prost(bytes = "vec", repeated, tag = "1")]
    pub root_prompt_messages_json: Vec<Vec<u8>>,
    #[prost(int32, optional, tag = "10")]
    pub mode: Option<i32>,
    #[prost(string, tag = "22")]
    pub client_name: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct ConversationAction {
    #[prost(oneof = "conversation_action::Action", tags = "1")]
    pub action: Option<conversation_action::Action>,
}

pub mod conversation_action {
    use super::*;

    #[derive(Clone, PartialEq, Oneof)]
    pub enum Action {
        #[prost(message, tag = "1")]
        UserMessageAction(UserMessageAction),
    }
}

#[derive(Clone, PartialEq, Message)]
pub struct UserMessageAction {
    #[prost(message, optional, tag = "1")]
    pub user_message: Option<UserMessage>,
}

#[derive(Clone, PartialEq, Message)]
pub struct UserMessage {
    #[prost(string, tag = "1")]
    pub text: String,
    #[prost(string, tag = "2")]
    pub message_id: String,
    #[prost(message, optional, tag = "3")]
    pub selected_context: Option<SelectedContext>,
    #[prost(int32, tag = "4")]
    pub mode: i32,
    #[prost(bytes = "vec", tag = "10")]
    pub selected_context_blob: Vec<u8>,
    #[prost(string, tag = "17")]
    pub correlation_id: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct SelectedContext {
    #[prost(message, repeated, tag = "1")]
    pub selected_images: Vec<SelectedImage>,
}

#[derive(Clone, PartialEq, Message)]
pub struct SelectedImage {
    #[prost(string, tag = "2")]
    pub uuid: String,
    #[prost(string, tag = "7")]
    pub mime_type: String,
    #[prost(oneof = "selected_image::DataOrBlobId", tags = "1, 8")]
    pub data_or_blob_id: Option<selected_image::DataOrBlobId>,
}

pub mod selected_image {
    use super::*;

    #[derive(Clone, PartialEq, Oneof)]
    pub enum DataOrBlobId {
        #[prost(bytes, tag = "1")]
        BlobId(Vec<u8>),
        #[prost(bytes, tag = "8")]
        Data(Vec<u8>),
    }
}

#[derive(Clone, PartialEq, Message)]
pub struct SelectedContextBlob {
    #[prost(bytes = "vec", repeated, tag = "1")]
    pub root_prompt_messages_json: Vec<Vec<u8>>,
    #[prost(string, tag = "22")]
    pub client_name: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct RequestedModel {
    #[prost(string, tag = "1")]
    pub model_id: String,
    #[prost(bool, tag = "2")]
    pub max_mode: bool,
    #[prost(message, repeated, tag = "3")]
    pub parameters: Vec<ModelParameter>,
}

#[derive(Clone, PartialEq, Message)]
pub struct ModelParameter {
    #[prost(string, tag = "1")]
    pub id: String,
    #[prost(string, tag = "2")]
    pub value: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct McpTools {
    #[prost(message, repeated, tag = "1")]
    pub mcp_tools: Vec<McpToolDefinition>,
}

#[derive(Clone, PartialEq, Message)]
pub struct McpToolDefinition {
    #[prost(string, tag = "1")]
    pub name: String,
    #[prost(string, tag = "2")]
    pub description: String,
    #[prost(bytes = "vec", tag = "3")]
    pub input_schema: Vec<u8>,
    #[prost(string, tag = "4")]
    pub provider_identifier: String,
    #[prost(string, tag = "5")]
    pub tool_name: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct AgentServerMessage {
    #[prost(oneof = "agent_server_message::Message", tags = "1, 2, 3, 4, 7")]
    pub message: Option<agent_server_message::Message>,
}

pub mod agent_server_message {
    use super::*;

    #[derive(Clone, PartialEq, Oneof)]
    pub enum Message {
        #[prost(message, tag = "1")]
        InteractionUpdate(InteractionUpdate),
        #[prost(message, tag = "2")]
        ExecServerMessage(ExecServerMessage),
        #[prost(message, tag = "3")]
        ConversationCheckpointUpdate(ConversationStateStructure),
        #[prost(message, tag = "4")]
        KvServerMessage(KvServerMessage),
        #[prost(message, tag = "7")]
        InteractionQuery(InteractionQuery),
    }
}

#[derive(Clone, PartialEq, Message)]
pub struct InteractionUpdate {
    #[prost(oneof = "interaction_update::Message", tags = "1, 4, 8, 14")]
    pub message: Option<interaction_update::Message>,
}

pub mod interaction_update {
    use super::*;

    #[derive(Clone, PartialEq, Oneof)]
    pub enum Message {
        #[prost(message, tag = "1")]
        TextDelta(TextDeltaUpdate),
        #[prost(message, tag = "4")]
        ThinkingDelta(ThinkingDeltaUpdate),
        #[prost(message, tag = "8")]
        TokenDelta(TokenDeltaUpdate),
        #[prost(message, tag = "14")]
        TurnEnded(TurnEndedUpdate),
    }
}

#[derive(Clone, PartialEq, Message)]
pub struct TextDeltaUpdate {
    #[prost(string, tag = "1")]
    pub text: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct ThinkingDeltaUpdate {
    #[prost(string, tag = "1")]
    pub text: String,
}

#[derive(Clone, Copy, PartialEq, Message)]
pub struct TokenDeltaUpdate {
    #[prost(int32, tag = "1")]
    pub tokens: i32,
}

#[derive(Clone, Copy, PartialEq, Message)]
pub struct TurnEndedUpdate {}

#[derive(Clone, PartialEq, Message)]
pub struct InteractionQuery {
    #[prost(uint32, tag = "1")]
    pub id: u32,
    #[prost(oneof = "interaction_query::Query", tags = "2, 3, 4, 5, 6, 7, 8, 9")]
    pub query: Option<interaction_query::Query>,
}

pub mod interaction_query {
    use super::*;

    #[derive(Clone, PartialEq, Oneof)]
    pub enum Query {
        #[prost(message, tag = "2")]
        WebSearch(EmptyInteractionQuery),
        #[prost(message, tag = "3")]
        AskQuestion(EmptyInteractionQuery),
        #[prost(message, tag = "4")]
        SwitchMode(EmptyInteractionQuery),
        #[prost(message, tag = "5")]
        ExaSearch(EmptyInteractionQuery),
        #[prost(message, tag = "6")]
        ExaFetch(EmptyInteractionQuery),
        #[prost(message, tag = "7")]
        CreatePlan(EmptyInteractionQuery),
        #[prost(message, tag = "8")]
        SetupVm(EmptyInteractionQuery),
        #[prost(message, tag = "9")]
        WebFetch(EmptyInteractionQuery),
    }
}

// KISS needs only the query type to approve a hosted operation or refuse an interaction.
#[derive(Clone, Copy, PartialEq, Message)]
pub struct EmptyInteractionQuery {}

#[derive(Clone, PartialEq, Message)]
pub struct InteractionResponse {
    #[prost(uint32, tag = "1")]
    pub id: u32,
    #[prost(oneof = "interaction_response::Result", tags = "2, 3, 4, 5, 6, 7, 9")]
    pub result: Option<interaction_response::Result>,
}

pub mod interaction_response {
    use super::*;

    #[derive(Clone, PartialEq, Oneof)]
    pub enum Result {
        #[prost(message, tag = "2")]
        WebSearch(InteractionPermission),
        #[prost(message, tag = "3")]
        AskQuestion(QuestionInteractionResponse),
        #[prost(message, tag = "4")]
        SwitchMode(InteractionPermission),
        #[prost(message, tag = "5")]
        ExaSearch(InteractionPermission),
        #[prost(message, tag = "6")]
        ExaFetch(InteractionPermission),
        #[prost(message, tag = "7")]
        CreatePlan(PlanInteractionResponse),
        #[prost(message, tag = "9")]
        WebFetch(InteractionPermission),
    }
}

// Search, fetch and mode-switch permissions share the same wire fields.
#[derive(Clone, PartialEq, Message)]
pub struct InteractionPermission {
    #[prost(oneof = "interaction_permission::Result", tags = "1, 2")]
    pub result: Option<interaction_permission::Result>,
}

pub mod interaction_permission {
    use super::*;

    #[derive(Clone, PartialEq, Oneof)]
    pub enum Result {
        #[prost(message, tag = "1")]
        Approved(EmptyInteractionQuery),
        #[prost(message, tag = "2")]
        Rejected(InteractionRejection),
    }
}

#[derive(Clone, PartialEq, Message)]
pub struct InteractionRejection {
    #[prost(string, tag = "1")]
    pub reason: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct QuestionInteractionResponse {
    #[prost(message, optional, tag = "1")]
    pub result: Option<QuestionInteractionResult>,
}

#[derive(Clone, PartialEq, Message)]
pub struct QuestionInteractionResult {
    #[prost(message, optional, tag = "3")]
    pub rejected: Option<InteractionRejection>,
}

#[derive(Clone, PartialEq, Message)]
pub struct PlanInteractionResponse {
    #[prost(message, optional, tag = "1")]
    pub result: Option<PlanInteractionResult>,
}

#[derive(Clone, PartialEq, Message)]
pub struct PlanInteractionResult {
    #[prost(message, optional, tag = "2")]
    pub error: Option<InteractionRejection>,
}

#[derive(Clone, PartialEq, Message)]
pub struct ExecServerMessage {
    #[prost(uint32, tag = "1")]
    pub id: u32,
    #[prost(string, tag = "15")]
    pub exec_id: String,
    #[prost(
        oneof = "exec_server_message::Message",
        tags = "2, 3, 5, 7, 8, 10, 11, 14, 36"
    )]
    pub message: Option<exec_server_message::Message>,
}

pub mod exec_server_message {
    use super::*;

    #[derive(Clone, PartialEq, Oneof)]
    pub enum Message {
        #[prost(message, tag = "2")]
        Shell(ShellArgs),
        #[prost(message, tag = "3")]
        Write(WriteArgs),
        #[prost(message, tag = "5")]
        Grep(GrepArgs),
        #[prost(message, tag = "7")]
        Read(ReadArgs),
        #[prost(message, tag = "8")]
        Ls(LsArgs),
        #[prost(message, tag = "10")]
        RequestContextArgs(RequestContextArgs),
        #[prost(message, tag = "11")]
        McpArgs(McpArgs),
        #[prost(message, tag = "14")]
        ShellStream(ShellArgs),
        #[prost(message, tag = "36")]
        McpState(McpStateExecArgs),
    }
}

#[derive(Clone, PartialEq, Message)]
pub struct ShellArgs {
    #[prost(string, tag = "1")]
    pub command: String,
    #[prost(string, tag = "2")]
    pub working_directory: String,
    #[prost(int32, tag = "3")]
    pub timeout: i32,
    #[prost(string, tag = "4")]
    pub tool_call_id: String,
    #[prost(int32, optional, tag = "14")]
    pub hard_timeout: Option<i32>,
}

#[derive(Clone, PartialEq, Message)]
pub struct McpArgs {
    #[prost(string, tag = "1")]
    pub name: String,
    #[prost(map = "string, bytes", tag = "2")]
    pub args: HashMap<String, Vec<u8>>,
    #[prost(string, tag = "3")]
    pub tool_call_id: String,
    #[prost(string, tag = "4")]
    pub provider_identifier: String,
    #[prost(string, tag = "5")]
    pub tool_name: String,
}

// Native file tools. Cursor sends these instead of MCP calls when the model
// picks its own Read, Grep or Ls tool.
#[derive(Clone, PartialEq, Message)]
pub struct ReadArgs {
    #[prost(string, tag = "1")]
    pub path: String,
    #[prost(string, tag = "2")]
    pub tool_call_id: String,
    #[prost(int32, optional, tag = "4")]
    pub offset: Option<i32>,
    #[prost(uint32, optional, tag = "5")]
    pub limit: Option<u32>,
    #[prost(uint32, optional, tag = "8")]
    pub max_chars: Option<u32>,
}

#[derive(Clone, PartialEq, Message)]
pub struct ReadResult {
    #[prost(oneof = "read_result::Result", tags = "1, 2")]
    pub result: Option<read_result::Result>,
}

pub mod read_result {
    use super::*;

    #[derive(Clone, PartialEq, Oneof)]
    pub enum Result {
        #[prost(message, tag = "1")]
        Success(ReadSuccess),
        #[prost(message, tag = "2")]
        Error(ReadError),
    }
}

#[derive(Clone, PartialEq, Message)]
pub struct ReadSuccess {
    #[prost(string, tag = "1")]
    pub path: String,
    #[prost(oneof = "read_success::Output", tags = "2, 5")]
    pub output: Option<read_success::Output>,
    #[prost(int32, tag = "3")]
    pub total_lines: i32,
    #[prost(int64, tag = "4")]
    pub file_size: i64,
    #[prost(bool, tag = "6")]
    pub truncated: bool,
    #[prost(bool, tag = "8")]
    pub range_applied: bool,
}

pub mod read_success {
    use super::*;

    #[derive(Clone, PartialEq, Oneof)]
    pub enum Output {
        #[prost(string, tag = "2")]
        Content(String),
        #[prost(bytes = "vec", tag = "5")]
        Data(Vec<u8>),
    }
}

#[derive(Clone, PartialEq, Message)]
pub struct ReadError {
    #[prost(string, tag = "1")]
    pub path: String,
    #[prost(string, tag = "2")]
    pub error: String,
}

// Cursor's own edit tools send the whole new file as a Write.
#[derive(Clone, PartialEq, Message)]
pub struct WriteArgs {
    #[prost(string, tag = "1")]
    pub path: String,
    #[prost(string, tag = "2")]
    pub file_text: String,
    #[prost(string, tag = "3")]
    pub tool_call_id: String,
    #[prost(bytes = "vec", tag = "5")]
    pub file_bytes: Vec<u8>,
}

#[derive(Clone, PartialEq, Message)]
pub struct WriteResult {
    #[prost(oneof = "write_result::Result", tags = "1, 5")]
    pub result: Option<write_result::Result>,
}

pub mod write_result {
    use super::*;

    #[derive(Clone, PartialEq, Oneof)]
    pub enum Result {
        #[prost(message, tag = "1")]
        Success(WriteSuccess),
        #[prost(message, tag = "5")]
        Error(WriteError),
    }
}

#[derive(Clone, PartialEq, Message)]
pub struct WriteSuccess {
    #[prost(string, tag = "1")]
    pub path: String,
    #[prost(int32, tag = "2")]
    pub lines_created: i32,
    #[prost(int32, tag = "3")]
    pub file_size: i32,
}

#[derive(Clone, PartialEq, Message)]
pub struct WriteError {
    #[prost(string, tag = "1")]
    pub path: String,
    #[prost(string, tag = "2")]
    pub error: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct GrepArgs {
    #[prost(string, tag = "1")]
    pub pattern: String,
    #[prost(string, optional, tag = "2")]
    pub path: Option<String>,
    #[prost(string, optional, tag = "3")]
    pub glob: Option<String>,
    #[prost(string, optional, tag = "4")]
    pub output_mode: Option<String>,
    #[prost(int32, optional, tag = "5")]
    pub context_before: Option<i32>,
    #[prost(int32, optional, tag = "6")]
    pub context_after: Option<i32>,
    #[prost(int32, optional, tag = "7")]
    pub context: Option<i32>,
    #[prost(bool, optional, tag = "8")]
    pub case_insensitive: Option<bool>,
    #[prost(int32, optional, tag = "10")]
    pub head_limit: Option<i32>,
    #[prost(string, tag = "14")]
    pub tool_call_id: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct GrepResult {
    #[prost(oneof = "grep_result::Result", tags = "1, 2")]
    pub result: Option<grep_result::Result>,
}

pub mod grep_result {
    use super::*;

    #[derive(Clone, PartialEq, Oneof)]
    pub enum Result {
        #[prost(message, tag = "1")]
        Success(GrepSuccess),
        #[prost(message, tag = "2")]
        Error(GrepError),
    }
}

#[derive(Clone, PartialEq, Message)]
pub struct GrepError {
    #[prost(string, tag = "1")]
    pub error: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct GrepSuccess {
    #[prost(string, tag = "1")]
    pub pattern: String,
    #[prost(string, tag = "2")]
    pub path: String,
    #[prost(string, tag = "3")]
    pub output_mode: String,
    #[prost(map = "string, message", tag = "4")]
    pub workspace_results: HashMap<String, GrepUnionResult>,
}

#[derive(Clone, PartialEq, Message)]
pub struct GrepUnionResult {
    #[prost(oneof = "grep_union_result::Result", tags = "1, 2, 3")]
    pub result: Option<grep_union_result::Result>,
}

pub mod grep_union_result {
    use super::*;

    #[derive(Clone, PartialEq, Oneof)]
    pub enum Result {
        #[prost(message, tag = "1")]
        Count(GrepCountResult),
        #[prost(message, tag = "2")]
        Files(GrepFilesResult),
        #[prost(message, tag = "3")]
        Content(GrepContentResult),
    }
}

#[derive(Clone, PartialEq, Message)]
pub struct GrepCountResult {
    #[prost(message, repeated, tag = "1")]
    pub counts: Vec<GrepFileCount>,
    #[prost(int32, tag = "2")]
    pub total_files: i32,
    #[prost(int32, tag = "3")]
    pub total_matches: i32,
    #[prost(bool, tag = "4")]
    pub client_truncated: bool,
}

#[derive(Clone, PartialEq, Message)]
pub struct GrepFileCount {
    #[prost(string, tag = "1")]
    pub file: String,
    #[prost(int32, tag = "2")]
    pub count: i32,
}

#[derive(Clone, PartialEq, Message)]
pub struct GrepFilesResult {
    #[prost(string, repeated, tag = "1")]
    pub files: Vec<String>,
    #[prost(int32, tag = "2")]
    pub total_files: i32,
    #[prost(bool, tag = "3")]
    pub client_truncated: bool,
}

#[derive(Clone, PartialEq, Message)]
pub struct GrepContentResult {
    #[prost(message, repeated, tag = "1")]
    pub matches: Vec<GrepFileMatch>,
    #[prost(int32, tag = "2")]
    pub total_lines: i32,
    #[prost(int32, tag = "3")]
    pub total_matched_lines: i32,
    #[prost(bool, tag = "4")]
    pub client_truncated: bool,
}

#[derive(Clone, PartialEq, Message)]
pub struct GrepFileMatch {
    #[prost(string, tag = "1")]
    pub file: String,
    #[prost(message, repeated, tag = "2")]
    pub matches: Vec<GrepContentMatch>,
}

#[derive(Clone, PartialEq, Message)]
pub struct GrepContentMatch {
    #[prost(int32, tag = "1")]
    pub line_number: i32,
    #[prost(string, tag = "2")]
    pub content: String,
    #[prost(bool, tag = "4")]
    pub is_context_line: bool,
}

#[derive(Clone, PartialEq, Message)]
pub struct LsArgs {
    #[prost(string, tag = "1")]
    pub path: String,
    #[prost(string, tag = "3")]
    pub tool_call_id: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct LsResult {
    #[prost(oneof = "ls_result::Result", tags = "1, 2")]
    pub result: Option<ls_result::Result>,
}

pub mod ls_result {
    use super::*;

    #[derive(Clone, PartialEq, Oneof)]
    pub enum Result {
        #[prost(message, tag = "1")]
        Success(LsSuccess),
        #[prost(message, tag = "2")]
        Error(LsError),
    }
}

#[derive(Clone, PartialEq, Message)]
pub struct LsSuccess {
    #[prost(message, optional, tag = "1")]
    pub directory_tree_root: Option<LsDirectoryTreeNode>,
}

#[derive(Clone, PartialEq, Message)]
pub struct LsDirectoryTreeNode {
    #[prost(string, tag = "1")]
    pub abs_path: String,
    #[prost(message, repeated, tag = "2")]
    pub children_dirs: Vec<LsDirectoryTreeNode>,
    #[prost(message, repeated, tag = "3")]
    pub children_files: Vec<LsFile>,
    #[prost(bool, tag = "4")]
    pub children_were_processed: bool,
    #[prost(int32, tag = "6")]
    pub num_files: i32,
}

// Upstream LsDirectoryTreeNode.File.
#[derive(Clone, PartialEq, Message)]
pub struct LsFile {
    #[prost(string, tag = "1")]
    pub name: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct LsError {
    #[prost(string, tag = "1")]
    pub path: String,
    #[prost(string, tag = "2")]
    pub error: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct McpStateExecArgs {
    #[prost(string, repeated, tag = "1")]
    pub server_identifiers: Vec<String>,
}

#[derive(Clone, PartialEq, Message)]
pub struct McpStateExecResult {
    #[prost(message, optional, tag = "1")]
    pub success: Option<McpStateSuccess>,
}

#[derive(Clone, PartialEq, Message)]
pub struct McpStateSuccess {
    #[prost(message, repeated, tag = "1")]
    pub servers: Vec<McpStateServer>,
}

#[derive(Clone, PartialEq, Message)]
pub struct McpStateServer {
    #[prost(string, tag = "1")]
    pub server_name: String,
    #[prost(string, tag = "2")]
    pub server_identifier: String,
    #[prost(message, repeated, tag = "5")]
    pub tools: Vec<McpToolDefinition>,
}

#[derive(Clone, PartialEq, Message)]
pub struct ExecClientMessage {
    #[prost(uint32, tag = "1")]
    pub id: u32,
    #[prost(string, tag = "15")]
    pub exec_id: String,
    #[prost(
        oneof = "exec_client_message::Message",
        tags = "2, 3, 5, 7, 8, 10, 11, 14, 36"
    )]
    pub message: Option<exec_client_message::Message>,
}

pub mod exec_client_message {
    use super::*;

    #[derive(Clone, PartialEq, Oneof)]
    pub enum Message {
        #[prost(message, tag = "2")]
        ShellResult(ShellResult),
        #[prost(message, tag = "3")]
        WriteResult(WriteResult),
        #[prost(message, tag = "5")]
        GrepResult(GrepResult),
        #[prost(message, tag = "7")]
        ReadResult(ReadResult),
        #[prost(message, tag = "8")]
        LsResult(LsResult),
        #[prost(message, tag = "10")]
        RequestContextResult(RequestContextResult),
        #[prost(message, tag = "11")]
        McpResult(McpResult),
        #[prost(message, tag = "14")]
        ShellStream(ShellStream),
        #[prost(message, tag = "36")]
        McpStateResult(McpStateExecResult),
    }
}

#[derive(Clone, PartialEq, Message)]
pub struct ShellResult {
    #[prost(oneof = "shell_result::Result", tags = "1, 2")]
    pub result: Option<shell_result::Result>,
}

pub mod shell_result {
    use super::*;

    #[derive(Clone, PartialEq, Oneof)]
    pub enum Result {
        #[prost(message, tag = "1")]
        Success(ShellOutcome),
        #[prost(message, tag = "2")]
        Failure(ShellOutcome),
    }
}

// ShellSuccess and ShellFailure share these upstream fields.
#[derive(Clone, PartialEq, Message)]
pub struct ShellOutcome {
    #[prost(string, tag = "1")]
    pub command: String,
    #[prost(string, tag = "2")]
    pub working_directory: String,
    #[prost(int32, tag = "3")]
    pub exit_code: i32,
    #[prost(string, tag = "5")]
    pub stdout: String,
    #[prost(string, tag = "6")]
    pub stderr: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct ShellStream {
    #[prost(oneof = "shell_stream::Event", tags = "1, 2, 3, 4")]
    pub event: Option<shell_stream::Event>,
}

pub mod shell_stream {
    use super::*;

    #[derive(Clone, PartialEq, Oneof)]
    pub enum Event {
        #[prost(message, tag = "1")]
        Stdout(ShellStreamOutput),
        #[prost(message, tag = "2")]
        Stderr(ShellStreamOutput),
        #[prost(message, tag = "3")]
        Exit(ShellStreamExit),
        #[prost(message, tag = "4")]
        Start(ShellStreamStart),
    }
}

#[derive(Clone, PartialEq, Message)]
pub struct ShellStreamOutput {
    #[prost(string, tag = "1")]
    pub data: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct ShellStreamExit {
    #[prost(uint32, tag = "1")]
    pub code: u32,
    #[prost(string, tag = "2")]
    pub cwd: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct ShellStreamStart {}

#[derive(Clone, PartialEq, Message)]
pub struct RequestContextArgs {}

#[derive(Clone, PartialEq, Message)]
pub struct RequestContextResult {
    #[prost(message, optional, tag = "1")]
    pub success: Option<RequestContextSuccess>,
}

#[derive(Clone, PartialEq, Message)]
pub struct RequestContextSuccess {
    #[prost(message, optional, tag = "1")]
    pub request_context: Option<RequestContext>,
}

#[derive(Clone, PartialEq, Message)]
pub struct RequestContext {
    #[prost(message, repeated, tag = "2")]
    pub rules: Vec<CursorRule>,
    #[prost(message, optional, tag = "4")]
    pub env: Option<RequestContextEnv>,
    #[prost(message, repeated, tag = "7")]
    pub tools: Vec<McpToolDefinition>,
}

#[derive(Clone, PartialEq, Message)]
pub struct RequestContextEnv {
    #[prost(string, tag = "1")]
    pub os_version: String,
    #[prost(string, repeated, tag = "2")]
    pub workspace_paths: Vec<String>,
    #[prost(string, tag = "3")]
    pub shell: String,
    #[prost(string, optional, tag = "21")]
    pub process_working_directory: Option<String>,
}

#[derive(Clone, PartialEq, Message)]
pub struct CursorRule {
    #[prost(string, tag = "1")]
    pub full_path: String,
    #[prost(string, tag = "2")]
    pub content: String,
    #[prost(message, optional, tag = "3")]
    pub rule_type: Option<CursorRuleType>,
    #[prost(int32, tag = "4")]
    pub source: i32,
}

#[derive(Clone, PartialEq, Message)]
pub struct CursorRuleType {
    #[prost(message, optional, tag = "1")]
    pub global: Option<CursorRuleTypeGlobal>,
}

#[derive(Clone, PartialEq, Message)]
pub struct CursorRuleTypeGlobal {}

#[derive(Clone, PartialEq, Message)]
pub struct McpResult {
    #[prost(oneof = "mcp_result::Result", tags = "1, 2")]
    pub result: Option<mcp_result::Result>,
}

pub mod mcp_result {
    use super::*;

    #[derive(Clone, PartialEq, Oneof)]
    pub enum Result {
        #[prost(message, tag = "1")]
        Success(McpSuccess),
        #[prost(message, tag = "2")]
        Error(McpError),
    }
}

#[derive(Clone, PartialEq, Message)]
pub struct McpSuccess {
    #[prost(message, repeated, tag = "1")]
    pub content: Vec<McpToolResultContentItem>,
    #[prost(bool, tag = "2")]
    pub is_error: bool,
}

#[derive(Clone, PartialEq, Message)]
pub struct McpError {
    #[prost(string, tag = "1")]
    pub error: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct McpToolResultContentItem {
    #[prost(oneof = "mcp_tool_result_content_item::Content", tags = "1, 2")]
    pub content: Option<mcp_tool_result_content_item::Content>,
}

pub mod mcp_tool_result_content_item {
    use super::*;

    #[derive(Clone, PartialEq, Oneof)]
    pub enum Content {
        #[prost(message, tag = "1")]
        Text(McpTextContent),
        #[prost(message, tag = "2")]
        Image(McpImageContent),
    }
}

#[derive(Clone, PartialEq, Message)]
pub struct McpTextContent {
    #[prost(string, tag = "1")]
    pub text: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct McpImageContent {
    #[prost(bytes = "vec", tag = "1")]
    pub data: Vec<u8>,
    #[prost(string, tag = "2")]
    pub mime_type: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct ExecClientControlMessage {
    #[prost(oneof = "exec_client_control_message::Message", tags = "1, 2, 3")]
    pub message: Option<exec_client_control_message::Message>,
}

pub mod exec_client_control_message {
    use super::*;

    #[derive(Clone, PartialEq, Oneof)]
    pub enum Message {
        #[prost(message, tag = "1")]
        StreamClose(ExecClientStreamClose),
        #[prost(message, tag = "2")]
        Throw(ExecClientThrow),
        #[prost(message, tag = "3")]
        Heartbeat(ExecClientHeartbeat),
    }
}

#[derive(Clone, PartialEq, Message)]
pub struct ExecClientStreamClose {
    #[prost(uint32, tag = "1")]
    pub id: u32,
}

#[derive(Clone, PartialEq, Message)]
pub struct ExecClientThrow {
    #[prost(uint32, tag = "1")]
    pub id: u32,
    #[prost(string, tag = "2")]
    pub error: String,
}

#[derive(Clone, Copy, PartialEq, Message)]
pub struct ExecClientHeartbeat {
    #[prost(uint32, tag = "1")]
    pub id: u32,
}

#[derive(Clone, Copy, PartialEq, Message)]
pub struct ClientHeartbeat {}

#[derive(Clone, PartialEq, Message)]
pub struct KvServerMessage {
    #[prost(uint32, tag = "1")]
    pub id: u32,
    #[prost(oneof = "kv_server_message::Message", tags = "2, 3")]
    pub message: Option<kv_server_message::Message>,
}

pub mod kv_server_message {
    use super::*;

    #[derive(Clone, PartialEq, Oneof)]
    pub enum Message {
        #[prost(message, tag = "2")]
        GetBlobArgs(GetBlobArgs),
        #[prost(message, tag = "3")]
        SetBlobArgs(SetBlobArgs),
    }
}

#[derive(Clone, PartialEq, Message)]
pub struct GetBlobArgs {
    #[prost(bytes = "vec", tag = "1")]
    pub blob_id: Vec<u8>,
}

#[derive(Clone, PartialEq, Message)]
pub struct SetBlobArgs {
    #[prost(bytes = "vec", tag = "1")]
    pub blob_id: Vec<u8>,
    #[prost(bytes = "vec", tag = "2")]
    pub blob_data: Vec<u8>,
}

#[derive(Clone, PartialEq, Message)]
pub struct KvClientMessage {
    #[prost(uint32, tag = "1")]
    pub id: u32,
    #[prost(oneof = "kv_client_message::Message", tags = "2, 3")]
    pub message: Option<kv_client_message::Message>,
}

pub mod kv_client_message {
    use super::*;

    #[derive(Clone, PartialEq, Oneof)]
    pub enum Message {
        #[prost(message, tag = "2")]
        GetBlobResult(GetBlobResult),
        #[prost(message, tag = "3")]
        SetBlobResult(SetBlobResult),
    }
}

#[derive(Clone, PartialEq, Message)]
pub struct GetBlobResult {
    #[prost(bytes = "vec", optional, tag = "1")]
    pub blob_data: Option<Vec<u8>>,
}

#[derive(Clone, Copy, PartialEq, Message)]
pub struct SetBlobResult {}

#[derive(Clone, PartialEq, Message)]
pub struct GetUsableModelsRequest {
    #[prost(string, repeated, tag = "1")]
    pub custom_model_ids: Vec<String>,
}

#[derive(Clone, PartialEq, Message)]
pub struct GetUsableModelsResponse {
    #[prost(message, repeated, tag = "1")]
    pub models: Vec<ModelDetails>,
}

#[derive(Clone, PartialEq, Message)]
pub struct GetDefaultModelForCliResponse {
    #[prost(message, optional, tag = "1")]
    pub model: Option<ModelDetails>,
}

#[derive(Clone, PartialEq, Message)]
pub struct ModelDetails {
    #[prost(string, tag = "1")]
    pub model_id: String,
    #[prost(string, tag = "3")]
    pub display_model_id: String,
    #[prost(string, tag = "4")]
    pub display_name: String,
    #[prost(string, tag = "5")]
    pub display_name_short: String,
    #[prost(string, repeated, tag = "6")]
    pub aliases: Vec<String>,
    #[prost(message, optional, tag = "2")]
    pub thinking_details: Option<ThinkingDetails>,
    #[prost(bool, optional, tag = "7")]
    pub max_mode: Option<bool>,
}

#[derive(Clone, Copy, PartialEq, Message)]
pub struct ThinkingDetails {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connect_decoder_accepts_split_and_joined_frames() {
        let first = frame(&TextDeltaUpdate { text: "one".into() });
        let second = frame(&TextDeltaUpdate { text: "two".into() });
        let joined = [first, second].concat();
        let mut decoder = FrameDecoder::default();
        assert!(decoder.push(&joined[..3]).unwrap().is_empty());
        let frames = decoder.push(&joined[3..]).unwrap();
        assert_eq!(frames.len(), 2);
        assert_eq!(
            TextDeltaUpdate::decode(frames[0].1.as_slice())
                .unwrap()
                .text,
            "one"
        );
        assert_eq!(
            TextDeltaUpdate::decode(frames[1].1.as_slice())
                .unwrap()
                .text,
            "two"
        );
        let third = frame(&TextDeltaUpdate { text: "三".into() });
        let joined = [joined, third[..6].to_vec()].concat();
        assert_eq!(decoder.push(&joined).unwrap().len(), 2);
        let frames = decoder.push(&third[6..]).unwrap();
        assert_eq!(frames.len(), 1);
        assert_eq!(
            TextDeltaUpdate::decode(frames[0].1.as_slice())
                .unwrap()
                .text,
            "三"
        );
    }

    #[test]
    fn client_run_request_round_trips() {
        let message = AgentClientMessage {
            message: Some(agent_client_message::Message::RunRequest(Box::new(
                AgentRunRequest {
                    requested_model: Some(RequestedModel {
                        model_id: "auto".into(),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            ))),
        };
        let decoded = AgentClientMessage::decode(message.encode_to_vec().as_slice()).unwrap();
        let Some(agent_client_message::Message::RunRequest(request)) = decoded.message else {
            panic!("run request");
        };
        assert_eq!(request.requested_model.unwrap().model_id, "auto");
    }
}
