//! Native Agent Client Protocol server over standard input and output.

mod schema;
mod wire;

use crate::args::Args;
use anyhow::Result;
use futures::stream::{FuturesUnordered, StreamExt as _};
use kiss_agent::{AgentEvent, AgentMessage, ToolResult};
use kiss_ai::{
    AssistantEvent, ContentBlock as KissContentBlock, ThinkingLevel, UserContent, UserMessage,
};
use kiss_coding::session::manager::SessionManager;
use kiss_coding::session_runner::{AgentSession, SessionEvent};
use kiss_sdk::{SessionOptions, SessionSource};
use schema::{
    CancelNotification, CloseSessionRequest, Content, ContentBlock, DeleteSessionRequest, Diff,
    EmbeddedResourceResource, ListSessionsRequest, LoadSessionRequest, McpServer,
    NewSessionRequest, PromptRequest, ResumeSessionRequest, SessionConfigOptionValue, SessionInfo,
    SessionNotification, SessionUpdate, SetSessionConfigOptionRequest, StopReason, ToolCallContent,
    ToolCallLocation, ToolCallStatus, ToolCallUpdate, ToolKind,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt as _, AsyncRead, AsyncWrite, BufReader};
use tokio::sync::mpsc;
use wire::{Client, Error, Message};

enum AcpEvent {
    Session(SessionEvent),
    MutationSnapshot {
        id: String,
        path: PathBuf,
        old_text: Option<String>,
    },
}

struct ActiveSession {
    agent: Arc<AgentSession>,
    cwd: PathBuf,
    events: tokio::sync::Mutex<mpsc::UnboundedReceiver<AcpEvent>>,
    prompt: tokio::sync::Mutex<()>,
    lifecycle: Mutex<AcpLifecycle>,
}

/// What the next waiting prompt must do. Prompts wait on `prompt` one at a
/// time, so a cancel or a close can arrive before a prompt begins to run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AcpLifecycle {
    Open,
    CancelRequested,
    Closed,
}

impl ActiveSession {
    fn lifecycle(&self) -> std::sync::MutexGuard<'_, AcpLifecycle> {
        self.lifecycle
            .lock()
            .expect("ACP session lifecycle poisoned")
    }

    fn close(&self) {
        *self.lifecycle() = AcpLifecycle::Closed;
    }

    fn request_cancel(&self) {
        let mut lifecycle = self.lifecycle();
        if *lifecycle == AcpLifecycle::Open {
            *lifecycle = AcpLifecycle::CancelRequested;
        }
    }

    /// Read the state and consume a pending cancel.
    fn take_cancel(&self) -> AcpLifecycle {
        let mut lifecycle = self.lifecycle();
        let current = *lifecycle;
        if current == AcpLifecycle::CancelRequested {
            *lifecycle = AcpLifecycle::Open;
        }
        current
    }
}

impl Drop for ActiveSession {
    fn drop(&mut self) {
        self.agent.abort();
    }
}

#[derive(Clone)]
struct KissAcpAgent {
    options: SessionOptions,
    sessions: Arc<Mutex<HashMap<String, Arc<ActiveSession>>>>,
}

impl KissAcpAgent {
    fn new(options: SessionOptions) -> Self {
        Self {
            options,
            sessions: Default::default(),
        }
    }

    fn session(&self, id: &str) -> Result<Arc<ActiveSession>, Error> {
        self.sessions
            .lock()
            .expect("ACP session map poisoned")
            .get(id)
            .cloned()
            .ok_or_else(|| Error::invalid_params(format!("unknown session: {id}")))
    }

    fn build_session(
        &self,
        cwd: PathBuf,
        source: SessionSource,
        mcp_servers: Vec<McpServer>,
    ) -> Result<(String, Arc<ActiveSession>), Error> {
        if !cwd.is_absolute() {
            return Err(Error::invalid_params(
                "session cwd must be an absolute path",
            ));
        }
        let (sender, receiver) = mpsc::unbounded_channel();
        let snapshot_cwd = cwd.clone();
        let sink = Arc::new(move |event: SessionEvent| {
            if let SessionEvent::Agent(agent_event) = &event
                && let AgentEvent::ToolExecutionStart {
                    tool_call_id,
                    tool_name,
                    args,
                } = agent_event.as_ref()
                && matches!(tool_name.as_str(), "edit" | "write")
                && let Some(path) = tool_path(args, &snapshot_cwd)
            {
                let old_text = std::fs::read_to_string(&path).ok();
                let _ = sender.send(AcpEvent::MutationSnapshot {
                    id: tool_call_id.clone(),
                    path,
                    old_text,
                });
            }
            let _ = sender.send(AcpEvent::Session(event));
        });
        let mut options = self.options.clone();
        options.cwd = cwd.clone();
        options.session = source;
        options.mcp_servers = acp_mcp_servers(mcp_servers)?;
        let built = options.build(sink).map_err(Error::internal)?;
        let id = built
            .session
            .manager
            .lock()
            .expect("session manager poisoned")
            .session_id()
            .to_string();
        let session = Arc::new(ActiveSession {
            agent: built.session,
            cwd,
            events: tokio::sync::Mutex::new(receiver),
            prompt: tokio::sync::Mutex::new(()),
            lifecycle: Mutex::new(AcpLifecycle::Open),
        });
        self.sessions
            .lock()
            .expect("ACP session map poisoned")
            .insert(id.clone(), session.clone());
        Ok((id, session))
    }

    fn open_session(
        &self,
        id: &str,
        cwd: PathBuf,
        mcp_servers: Vec<McpServer>,
    ) -> Result<Arc<ActiveSession>, Error> {
        if let Ok(session) = self.session(id) {
            return Ok(session);
        }
        // With --no-session nothing is saved, so no saved file may be
        // opened and appended to either.
        if self.options.session == SessionSource::InMemory {
            return Err(
                Error::resource_not_found(id).data(
                    format!(
                        "session {id} cannot be loaded because kiss acp runs with --no-session, which saves and opens no session files. Restart kiss acp without --no-session to load saved sessions."
                    ),
                ),
            );
        }
        let reference = id.to_string();
        // ACP names sessions by exact id, never by path or prefix.
        let path = SessionManager::list_all(&self.options.sessions_directory())
            .map_err(Error::internal)?
            .into_iter()
            .find(|listing| listing.id == reference)
            .map(|listing| listing.path)
            .ok_or_else(|| Error::resource_not_found(id))?;
        let stored_cwd = SessionManager::open(&path)
            .map_err(Error::internal)?
            .cwd()
            .to_path_buf();
        if stored_cwd != cwd {
            return Err(Error::invalid_params(format!(
                "session {id} belongs to {}, not {}",
                stored_cwd.display(),
                cwd.display()
            )));
        }
        let (opened_id, session) =
            self.build_session(cwd, SessionSource::Open(path), mcp_servers)?;
        if opened_id != id {
            return Err(Error::invalid_params(format!(
                "session id {id} resolved to {opened_id}"
            )));
        }
        Ok(session)
    }

    fn list_sessions(&self, request: ListSessionsRequest) -> Result<Value, Error> {
        const PAGE_SIZE: usize = 100;

        if self.options.session == SessionSource::InMemory {
            return Err(Error::method_not_found());
        }
        if request.cwd.as_ref().is_some_and(|cwd| !cwd.is_absolute()) {
            return Err(Error::invalid_params(
                "session list cwd must be an absolute path",
            ));
        }
        let directory = self.options.sessions_directory();
        let listings = match request.cwd.as_deref() {
            Some(cwd) => SessionManager::list(cwd, &directory),
            None => SessionManager::list_all(&directory),
        }
        .map_err(Error::internal)?;
        let mut sessions = listings
            .into_iter()
            .filter_map(|listing| {
                let cwd = PathBuf::from(listing.cwd);
                cwd.is_absolute().then(|| SessionInfo {
                    session_id: listing.id,
                    cwd,
                    title: listing.name.or(listing.first_message),
                    updated_at: jiff::Timestamp::try_from(listing.modified)
                        .ok()
                        .map(|time| format!("{time:.0}")),
                })
            })
            .collect::<Vec<_>>();
        for (id, session) in self
            .sessions
            .lock()
            .expect("ACP session map poisoned")
            .iter()
        {
            if request.cwd.as_ref().is_some_and(|cwd| cwd != &session.cwd)
                || sessions.iter().any(|listed| &listed.session_id == id)
            {
                continue;
            }
            let unsaved = SessionInfo {
                session_id: id.clone(),
                cwd: session.cwd.clone(),
                title: None,
                updated_at: None,
            };
            sessions.insert(0, unsaved);
        }
        let offset = request
            .cursor
            .as_deref()
            .map(|cursor| cursor.strip_prefix("kiss:").unwrap_or("").parse::<usize>())
            .transpose()
            .map_err(|_| Error::invalid_params("invalid session list cursor"))?
            .unwrap_or(0);
        if offset > sessions.len() {
            return Err(Error::invalid_params("session list cursor is out of range"));
        }
        let end = offset.saturating_add(PAGE_SIZE).min(sessions.len());
        let mut response = json!({ "sessions": sessions[offset..end] });
        if end < sessions.len() {
            response["nextCursor"] = format!("kiss:{end}").into();
        }
        Ok(response)
    }

    fn delete_session(&self, id: &str) -> Result<(), Error> {
        if self.options.session == SessionSource::InMemory {
            return Err(Error::method_not_found());
        }
        let active = {
            let mut sessions = self.sessions.lock().expect("ACP session map poisoned");
            if sessions
                .get(id)
                .is_some_and(|session| session.agent.is_running())
            {
                return Err(Error::invalid_params(
                    "cancel or close the active prompt before deleting its session",
                ));
            }
            let session = sessions.remove(id);
            if let Some(session) = &session {
                session.close();
            }
            session
        };
        if let Some(session) = &active {
            session.agent.abort();
        }
        drop(active);

        let path = SessionManager::list_all(&self.options.sessions_directory())
            .map_err(Error::internal)?
            .into_iter()
            .find(|listing| listing.id == id)
            .map(|listing| listing.path);
        if let Some(path) = path
            && let Err(error) = std::fs::remove_file(path)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            return Err(Error::internal(error));
        }
        Ok(())
    }

    fn set_config_option(&self, request: SetSessionConfigOptionRequest) -> Result<Value, Error> {
        let session = self.session(&request.session_id)?;
        if session.agent.is_running() {
            return Err(Error::invalid_params(
                "session configuration cannot change during a prompt",
            ));
        }
        let SessionConfigOptionValue::ValueId { value } = request.value else {
            return Err(Error::invalid_params(
                "KISS ACP session options require a selected value",
            ));
        };
        match request.config_id.as_str() {
            "model" => {
                let current = session.agent.model();
                let model = session
                    .agent
                    .registry
                    .available_models()
                    .into_iter()
                    .map(|(_, model)| model)
                    .find(|model| model_value(model) == value)
                    .cloned()
                    .or_else(|| (model_value(&current) == value).then_some(current))
                    .ok_or_else(|| {
                        Error::invalid_params(format!("unknown or unavailable model: {value}"))
                    })?;
                session.agent.set_model(model);
            }
            "thought_level" => {
                let level = ThinkingLevel::parse(&value).ok_or_else(|| {
                    Error::invalid_params(format!("unknown thinking level: {value}"))
                })?;
                if !session
                    .agent
                    .model()
                    .supported_thinking_levels()
                    .contains(&level)
                {
                    return Err(Error::invalid_params(format!(
                        "thinking level is not supported: {value}"
                    )));
                }
                session.agent.set_thinking_level(level);
            }
            other => {
                return Err(Error::invalid_params(format!(
                    "unknown session configuration option: {other}"
                )));
            }
        }
        Ok(json!({ "configOptions": session_config_options(&session.agent) }))
    }

    /// Answers `initialize`. KISS speaks version 1 with every client.
    fn initialize(&self, params: &Value) -> Result<Value, Error> {
        let version = params.get("protocolVersion").and_then(Value::as_u64);
        if version.is_none_or(|version| version > u16::MAX.into()) {
            return Err(Error::invalid_params(
                "initialize.protocolVersion must be a valid ACP protocol version",
            ));
        }
        let is_saved = self.options.session != SessionSource::InMemory;
        let session_capabilities = if is_saved {
            json!({ "list": {}, "delete": {}, "resume": {}, "close": {} })
        } else {
            json!({ "resume": {}, "close": {} })
        };
        Ok(json!({
            "protocolVersion": 1,
            "agentCapabilities": {
                "loadSession": is_saved,
                "promptCapabilities": { "image": true, "audio": false, "embeddedContext": true },
                "mcpCapabilities": { "http": true, "sse": false },
                "sessionCapabilities": session_capabilities,
                "auth": {},
            },
            "authMethods": [],
            "agentInfo": {
                "name": "kiss",
                "title": "KISS",
                "version": env!("CARGO_PKG_VERSION"),
            },
        }))
    }

    /// Answers every request except `initialize` and `session/prompt`.
    fn answer(&self, method: &str, params: Value, client: &Client) -> Result<Value, Error> {
        match method {
            "session/new" => {
                let request: NewSessionRequest = wire::params(params)?;
                let source = if self.options.session == SessionSource::InMemory {
                    SessionSource::InMemory
                } else {
                    SessionSource::Create
                };
                let (id, session) = self.build_session(request.cwd, source, request.mcp_servers)?;
                let options = session_config_options(&session.agent);
                Ok(json!({ "sessionId": id, "configOptions": options }))
            }
            "session/load" => {
                let request: LoadSessionRequest = wire::params(params)?;
                let id = &request.session_id;
                let session = self.open_session(id, request.cwd, request.mcp_servers)?;
                replay_history(id, &session.agent, client);
                Ok(json!({ "configOptions": session_config_options(&session.agent) }))
            }
            "session/resume" => {
                let request: ResumeSessionRequest = wire::params(params)?;
                let session =
                    self.open_session(&request.session_id, request.cwd, request.mcp_servers)?;
                Ok(json!({ "configOptions": session_config_options(&session.agent) }))
            }
            "session/list" => {
                let request: Option<ListSessionsRequest> = wire::params(params)?;
                self.list_sessions(request.unwrap_or_default())
            }
            "session/delete" => {
                let request: DeleteSessionRequest = wire::params(params)?;
                self.delete_session(&request.session_id)?;
                Ok(json!({}))
            }
            "session/set_config_option" => self.set_config_option(wire::params(params)?),
            "session/close" => {
                let request: CloseSessionRequest = wire::params(params)?;
                let mut sessions = self.sessions.lock().expect("ACP session map poisoned");
                if let Some(session) = sessions.remove(&request.session_id) {
                    session.close();
                    session.agent.abort();
                }
                Ok(json!({}))
            }
            _ => Err(Error::method_not_found().data(method)),
        }
    }

    /// Reads a prompt and finds its session.
    fn accept_prompt(&self, params: Value) -> Result<Turn, Error> {
        let request: PromptRequest = wire::params(params)?;
        let session = self.session(&request.session_id)?;
        let message = prompt_message(request.prompt)?;
        // A new prompt request is not covered by an earlier cancel.
        session.take_cancel();
        Ok(Turn {
            session,
            session_id: request.session_id,
            message,
        })
    }

    /// Serves a client until the input ends. Prompts that still run then stop
    /// without an answer.
    async fn serve(
        self,
        input: impl AsyncRead + Unpin,
        output: impl AsyncWrite + Unpin + Send + 'static,
    ) -> Result<(), Error> {
        let (client, lines) = Client::new();
        let mut writer = tokio::spawn(wire::write(lines, output));
        let mut input = BufReader::new(input);
        let mut line = Vec::new();
        let mut is_initialized = false;
        // They are polled in the order in which they came, so that the prompts
        // of a session run in that order.
        let mut prompts = FuturesUnordered::new();
        loop {
            tokio::select! {
                read = input.read_until(b'\n', &mut line) => {
                    // The last line may have no end.
                    if read.map_err(Error::internal)? == 0 && line.is_empty() {
                        break;
                    }
                }
                // The output failed. `client` keeps it open otherwise.
                written = &mut writer => {
                    return written.map_err(Error::internal)?.map_err(Error::internal);
                }
                Some(()) = prompts.next() => continue,
            }
            if line.ends_with(b"\n") {
                line.pop();
                line.pop_if(|byte| *byte == b'\r');
            }
            let message = wire::read(&String::from_utf8_lossy(&line));
            line.clear();
            match message {
                Ok(Some(Message::Request { id, method, params })) => {
                    let result = match method.as_str() {
                        "initialize" => {
                            let result = self.initialize(&params);
                            is_initialized |= result.is_ok();
                            result
                        }
                        _ if !is_initialized => Err(Error::invalid_request().data(format!(
                            "ACP initialization must complete before `{method}` can be used"
                        ))),
                        "session/prompt" => match self.accept_prompt(params) {
                            Ok(turn) => {
                                let client = client.clone();
                                prompts.push(async move {
                                    client.answer(&id, turn.run(&client).await);
                                });
                                continue;
                            }
                            Err(error) => Err(error),
                        },
                        _ => self.answer(&method, params, &client),
                    };
                    client.answer(&id, result);
                }
                Ok(Some(Message::Notification { method, params })) => {
                    if method == "session/cancel"
                        && let Ok(CancelNotification { session_id, .. }) = wire::params(params)
                        && let Ok(session) = self.session(&session_id)
                    {
                        session.request_cancel();
                        session.agent.abort();
                    }
                }
                Ok(None) => {}
                Err(error) => client.answer(&Value::Null, Err(error)),
            }
        }
        drop(prompts);
        drop(client);
        writer
            .await
            .map_err(Error::internal)?
            .map_err(Error::internal)
    }
}

/// A prompt that was accepted.
struct Turn {
    session: Arc<ActiveSession>,
    session_id: String,
    message: UserMessage,
}

impl Turn {
    /// Runs the prompt when those before it are done.
    async fn run(self, client: &Client) -> Result<Value, Error> {
        let Self {
            session,
            session_id,
            message,
        } = self;
        let _guard = session.prompt.lock().await;
        match session.take_cancel() {
            AcpLifecycle::Closed => return Err(Error::resource_not_found(&session_id)),
            AcpLifecycle::CancelRequested => {
                return Ok(json!({ "stopReason": StopReason::Cancelled }));
            }
            AcpLifecycle::Open => {}
        }
        let mut receiver = session.events.lock().await;
        while receiver.try_recv().is_ok() {}
        let mode = session.agent.prompt_mode_for(&message.content.as_text());
        let run = session
            .agent
            .prompt_with_mode(vec![AgentMessage::User(message)], mode);
        tokio::pin!(run);
        let mut report = Report {
            client,
            session_id: &session_id,
            cwd: &session.cwd,
            snapshots: HashMap::new(),
            outcome: Ok(StopReason::EndTurn),
        };
        loop {
            tokio::select! {
                () = &mut run => {
                    while let Ok(event) = receiver.try_recv() {
                        report.forward(event);
                    }
                    break;
                }
                event = receiver.recv() => {
                    let Some(event) = event else { break };
                    report.forward(event);
                }
            }
        }
        let (used, size) = session.agent.context_usage();
        report.send(SessionUpdate::UsageUpdate { used, size });
        match report.outcome {
            Ok(reason) => Ok(json!({ "stopReason": reason })),
            Err(error) => Err(Error::internal(error)),
        }
    }
}

pub async fn run(args: &Args) -> Result<i32> {
    // An ACP client chooses sessions itself, so --session, --fork and
    // --continue do not apply and must not be resolved.
    let args = Args {
        session: None,
        fork: None,
        continue_recent: false,
        ..args.clone()
    };
    let options = super::rpc::options_from_args(&args)?;
    KissAcpAgent::new(options)
        .serve(tokio::io::stdin(), tokio::io::stdout())
        .await?;
    Ok(0)
}

fn prompt_message(prompt: Vec<ContentBlock>) -> Result<UserMessage, Error> {
    let mut content = Vec::with_capacity(prompt.len());
    for block in prompt {
        content.push(match block {
            ContentBlock::Text(text) => KissContentBlock::text(text.text),
            ContentBlock::Image(image) => KissContentBlock::Image {
                data: image.data,
                mime_type: image.mime_type,
            },
            ContentBlock::ResourceLink(link) => KissContentBlock::text(format!(
                "<resource name=\"{}\" uri=\"{}\" />",
                link.name, link.uri
            )),
            ContentBlock::Resource(embedded) => KissContentBlock::text(match embedded.resource {
                EmbeddedResourceResource::Text(resource) => format!(
                    "<resource uri=\"{}\">\n{}\n</resource>",
                    resource.uri, resource.text
                ),
                EmbeddedResourceResource::Blob(resource) => format!(
                    "<resource uri=\"{}\" mime_type=\"{}\" encoding=\"base64\">\n{}\n</resource>",
                    resource.uri,
                    resource
                        .mime_type
                        .as_deref()
                        .unwrap_or("application/octet-stream"),
                    resource.blob
                ),
            }),
            ContentBlock::Audio(_) => {
                return Err(Error::invalid_params(
                    "KISS does not advertise ACP audio prompt support",
                ));
            }
        });
    }
    if content.is_empty() {
        return Err(Error::invalid_params("prompt is empty"));
    }
    Ok(UserMessage {
        content: UserContent::Blocks(content),
        timestamp: kiss_ai::now_ms(),
    })
}

fn model_value(model: &kiss_ai::Model) -> String {
    format!("{}/{}", model.provider, model.id)
}

/// The options that a client can change: the model, and the thinking level of
/// a model that has any.
fn session_config_options(session: &AgentSession) -> Value {
    let current_model = session.model();
    let current_value = model_value(&current_model);
    let mut models: Vec<Value> = session
        .registry
        .available_models()
        .into_iter()
        .map(|(_, model)| json!({ "value": model_value(model), "name": model.display_name() }))
        .collect();
    if !models
        .iter()
        .any(|option| option["value"] == *current_value)
    {
        let current = json!({ "value": current_value, "name": current_model.display_name() });
        models.insert(0, current);
    }
    let mut options = vec![json!({
        "id": "model",
        "name": "Model",
        "category": "model",
        "type": "select",
        "currentValue": current_value,
        "options": models,
    })];
    if current_model.reasoning {
        let levels: Vec<Value> = current_model
            .supported_thinking_levels()
            .into_iter()
            .map(|level| json!({ "value": level.as_str(), "name": level.as_str() }))
            .collect();
        options.push(json!({
            "id": "thought_level",
            "name": "Thinking level",
            "category": "thought_level",
            "type": "select",
            "currentValue": session.thinking_level().as_str(),
            "options": levels,
        }));
    }
    options.into()
}

fn acp_mcp_servers(
    servers: Vec<McpServer>,
) -> Result<BTreeMap<String, kiss_mcp::ServerEntry>, Error> {
    let mut result = BTreeMap::new();
    for server in servers {
        let (name, entry) = match server {
            McpServer::Stdio(server) => {
                if !server.command.is_absolute() {
                    return Err(Error::invalid_params(format!(
                        "MCP command must be absolute: {}",
                        server.command.display()
                    )));
                }
                let entry = kiss_mcp::ServerEntry {
                    command: Some(server.command.display().to_string()),
                    args: server.args,
                    env: server
                        .env
                        .into_iter()
                        .map(|variable| (variable.name, variable.value))
                        .collect(),
                    ..Default::default()
                };
                (server.name, entry)
            }
            McpServer::Http(server) => {
                let entry = kiss_mcp::ServerEntry {
                    url: Some(server.url),
                    headers: server
                        .headers
                        .into_iter()
                        .map(|header| (header.name, header.value))
                        .collect(),
                    ..Default::default()
                };
                (server.name, entry)
            }
            McpServer::Sse(server) => {
                return Err(Error::invalid_params(format!(
                    "SSE MCP server '{}' is not supported",
                    server.name
                )));
            }
        };
        entry.validate(&name).map_err(Error::internal)?;
        if result.insert(name.clone(), entry).is_some() {
            return Err(Error::invalid_params(format!(
                "duplicate MCP server name: {name}"
            )));
        }
    }
    Ok(result)
}

fn replay_history(session_id: &str, session: &AgentSession, client: &Client) {
    let messages = session
        .manager
        .lock()
        .expect("session manager poisoned")
        .build_session_context()
        .messages;
    let send = |update| send_update(client, session_id, update);
    for message in &messages {
        match message {
            AgentMessage::User(user) => match &user.content {
                UserContent::Text(text) => send(SessionUpdate::UserMessageChunk {
                    content: Content::Text { text },
                }),
                UserContent::Blocks(blocks) => {
                    for content in blocks.iter().filter_map(output_content) {
                        send(SessionUpdate::UserMessageChunk { content });
                    }
                }
            },
            AgentMessage::Assistant(assistant) => {
                for block in &assistant.content {
                    if let Some(content) = output_content(block) {
                        // Replay reasoning the way the live stream sends it.
                        send(if matches!(block, KissContentBlock::Thinking { .. }) {
                            SessionUpdate::AgentThoughtChunk { content }
                        } else {
                            SessionUpdate::AgentMessageChunk { content }
                        });
                    }
                }
            }
            _ => {}
        }
    }
}

fn send_update(client: &Client, session_id: &str, update: SessionUpdate) {
    client.notify("session/update", SessionNotification { session_id, update });
}

/// Tells the client what happens during a prompt.
struct Report<'a> {
    client: &'a Client,
    session_id: &'a str,
    cwd: &'a Path,
    /// The files that a tool is about to change, by the id of its call, with
    /// their old text.
    snapshots: HashMap<String, (PathBuf, Option<String>)>,
    /// Why the prompt ended.
    outcome: Result<StopReason, String>,
}

impl Report<'_> {
    fn send(&self, update: SessionUpdate) {
        send_update(self.client, self.session_id, update);
    }

    fn forward(&mut self, event: AcpEvent) {
        let event = match event {
            AcpEvent::MutationSnapshot { id, path, old_text } => {
                self.snapshots.insert(id, (path, old_text));
                return;
            }
            AcpEvent::Session(SessionEvent::Agent(event)) => event,
            AcpEvent::Session(_) => return,
        };
        match event.as_ref() {
            AgentEvent::MessageUpdate {
                assistant_event, ..
            } => match assistant_event.as_ref() {
                AssistantEvent::TextDelta { delta, .. } => {
                    self.send(SessionUpdate::AgentMessageChunk {
                        content: Content::Text { text: delta },
                    });
                }
                AssistantEvent::ThinkingDelta { delta, .. } => {
                    self.send(SessionUpdate::AgentThoughtChunk {
                        content: Content::Text { text: delta },
                    });
                }
                AssistantEvent::ToolCallStart { tool_call, .. } => {
                    self.send(SessionUpdate::ToolCall {
                        tool_call_id: &tool_call.id,
                        title: tool_title(&tool_call.name),
                        kind: tool_kind(&tool_call.name),
                    });
                }
                _ => {}
            },
            // The last assistant message decides the outcome, so a failed
            // attempt that a retry then answered is not an error.
            AgentEvent::MessageEnd {
                message: AgentMessage::Assistant(message),
            } => {
                let error = message.error_message.as_deref();
                self.outcome = prompt_stop_reason(message.stop_reason, error);
            }
            AgentEvent::ToolExecutionStart {
                tool_call_id,
                tool_name,
                args,
            } => self.send(SessionUpdate::ToolCallUpdate(ToolCallUpdate {
                tool_call_id,
                status: Some(ToolCallStatus::InProgress),
                kind: Some(tool_kind(tool_name)),
                locations: Some(tool_locations(args, self.cwd)),
                raw_input: Some(args),
                ..Default::default()
            })),
            AgentEvent::ToolExecutionUpdate {
                tool_call_id,
                partial,
                ..
            } => self.send(SessionUpdate::ToolCallUpdate(ToolCallUpdate {
                tool_call_id,
                content: Some(tool_content(partial, None)),
                raw_output: Some(&partial.details),
                ..Default::default()
            })),
            AgentEvent::ToolExecutionEnd {
                tool_call_id,
                result,
                is_error,
                ..
            } => {
                let snapshot = self.snapshots.remove(tool_call_id);
                let diff = snapshot.and_then(|(path, old_text)| {
                    let new_text = std::fs::read_to_string(&path).ok()?;
                    Some(Diff {
                        path,
                        old_text,
                        new_text,
                    })
                });
                self.send(SessionUpdate::ToolCallUpdate(ToolCallUpdate {
                    tool_call_id,
                    status: Some(if *is_error {
                        ToolCallStatus::Failed
                    } else {
                        ToolCallStatus::Completed
                    }),
                    content: Some(tool_content(result, diff)),
                    raw_output: Some(&result.details),
                    ..Default::default()
                }));
            }
            _ => {}
        }
    }
}

fn prompt_stop_reason(
    reason: kiss_ai::StopReason,
    error_message: Option<&str>,
) -> Result<StopReason, String> {
    match reason {
        kiss_ai::StopReason::Length => Ok(StopReason::MaxTokens),
        kiss_ai::StopReason::Aborted => Ok(StopReason::Cancelled),
        kiss_ai::StopReason::Error => Err(error_message.unwrap_or("model request failed").into()),
        _ => Ok(StopReason::EndTurn),
    }
}

fn output_content(block: &KissContentBlock) -> Option<Content<'_>> {
    match block {
        KissContentBlock::Text { text, .. } | KissContentBlock::Thinking { thinking: text, .. } => {
            Some(Content::Text { text })
        }
        KissContentBlock::Image { data, mime_type } => Some(Content::Image { data, mime_type }),
        KissContentBlock::ToolCall(_) => None,
    }
}

fn tool_content(result: &ToolResult, diff: Option<Diff>) -> Vec<ToolCallContent<'_>> {
    let mut content: Vec<ToolCallContent> = result
        .content
        .iter()
        .filter_map(output_content)
        .map(|content| ToolCallContent::Content { content })
        .collect();
    if let Some(diff) = diff {
        content.push(ToolCallContent::Diff(diff));
    } else if let Some(patch) = result.details.get("diff").and_then(Value::as_str) {
        content.push(ToolCallContent::Content {
            content: Content::Text { text: patch },
        });
    }
    content
}

fn tool_kind(name: &str) -> ToolKind {
    match name {
        "read" | "ls" => ToolKind::Read,
        "write" | "edit" => ToolKind::Edit,
        "grep" | "find" => ToolKind::Search,
        "bash" => ToolKind::Execute,
        "mcp" => ToolKind::Fetch,
        _ => ToolKind::Other,
    }
}

fn tool_title(name: &str) -> &str {
    match name {
        "read" => "Read file",
        "write" => "Write file",
        "edit" => "Edit file",
        "bash" => "Run command",
        "grep" => "Search text",
        "find" => "Find files",
        "ls" => "List directory",
        "mcp" => "Use MCP server",
        other => other,
    }
}

fn tool_path(args: &Value, cwd: &Path) -> Option<PathBuf> {
    let path = args
        .get("path")
        .or_else(|| args.get("filePath"))
        .and_then(Value::as_str)?;
    Some(kiss_agent::tools::path::resolve(cwd, path))
}

fn tool_locations(args: &Value, cwd: &Path) -> Vec<ToolCallLocation> {
    tool_path(args, cwd)
        .map(|path| ToolCallLocation { path })
        .into_iter()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use kiss_sdk::mock::{MockProvider, MockScript, MockTurn};
    use tokio::io::{AsyncWriteExt as _, DuplexStream, Lines, ReadHalf, WriteHalf};

    /// The other side of the connection: an editor that asks and listens.
    struct Editor {
        input: WriteHalf<DuplexStream>,
        output: Lines<BufReader<ReadHalf<DuplexStream>>>,
        asked: u64,
        /// The parameters of the updates so far.
        updates: Vec<Value>,
    }

    impl Editor {
        async fn connect(agent: KissAcpAgent) -> Self {
            let (editor, server) = tokio::io::duplex(1 << 20);
            let (input, output) = tokio::io::split(server);
            tokio::spawn(agent.serve(input, output));
            let (output, input) = tokio::io::split(editor);
            Self {
                input,
                output: BufReader::new(output).lines(),
                asked: 0,
                updates: Vec::new(),
            }
        }

        async fn send(&mut self, message: Value) {
            let line = format!("{message}\n");
            self.input.write_all(line.as_bytes()).await.unwrap();
        }

        async fn start(&mut self, method: &str, params: Value) -> u64 {
            self.asked += 1;
            let id = self.asked;
            self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
                .await;
            id
        }

        /// Waits for the answer to a request: its result or its error.
        async fn answer(&mut self, id: u64) -> Result<Value, Value> {
            let limit = std::time::Duration::from_secs(20);
            loop {
                let line = tokio::time::timeout(limit, self.output.next_line()).await;
                let line = line.expect("an answer in time").unwrap().unwrap();
                let mut message: Value = serde_json::from_str(&line).unwrap();
                if message["method"] == "session/update" {
                    self.updates.push(message["params"]["update"].take());
                } else if message["id"] == id {
                    return match message.get_mut("error") {
                        Some(error) => Err(error.take()),
                        None => Ok(message["result"].take()),
                    };
                }
            }
        }

        async fn ask(&mut self, method: &str, params: Value) -> Result<Value, Value> {
            let id = self.start(method, params).await;
            self.answer(id).await
        }

        /// Starts a session. The answer is its id.
        async fn open(&mut self, cwd: &Path) -> String {
            self.ask("initialize", json!({"protocolVersion": 1}))
                .await
                .unwrap();
            let params = json!({"cwd": cwd, "mcpServers": []});
            let session = self.ask("session/new", params).await.unwrap();
            session["sessionId"].as_str().unwrap().to_owned()
        }

        fn text(&self) -> String {
            let chunks = self.updates.iter();
            let texts = chunks.filter(|update| update["sessionUpdate"] == "agent_message_chunk");
            texts
                .filter_map(|update| update["content"]["text"].as_str())
                .collect()
        }
    }

    fn prompt(session: &str, text: &str) -> Value {
        json!({"sessionId": session, "prompt": [{"type": "text", "text": text}]})
    }

    fn agent(provider: &MockProvider, session: SessionSource, directory: &Path) -> KissAcpAgent {
        KissAcpAgent::new(SessionOptions {
            model: Some("mock/mock-1".into()),
            models_file: Some(provider.catalog_path()),
            settings: Some(kiss_coding::Settings::default()),
            session,
            session_dir: Some(directory.join("sessions")),
            no_context_files: true,
            ..Default::default()
        })
    }

    #[test]
    fn prompt_keeps_images_and_embeds_resources() {
        let prompt = serde_json::from_value(json!([
            {"type": "text", "text": "inspect"},
            {"type": "image", "data": "aGVsbG8=", "mimeType": "image/png"},
            {"type": "resource_link", "name": "main", "uri": "file:///work/main.rs"},
            {"type": "resource", "resource": {"text": "fn main() {}", "uri": "file:///work/main.rs"}},
            {"type": "resource", "resource": {"blob": "AAE=", "uri": "file:///work/data.bin"}},
        ]));
        let message = prompt_message(prompt.unwrap()).unwrap();
        let UserContent::Blocks(blocks) = &message.content else {
            panic!("typed prompt blocks");
        };
        assert!(matches!(blocks[1], KissContentBlock::Image { .. }));
        let text = message.content.as_text();
        assert!(text.contains("file:///work/main.rs"));
        assert!(text.contains("fn main() {}"));
        assert!(text.contains("AAE="));
    }

    #[test]
    fn tool_paths_are_absolute_and_kinds_are_specific() {
        let cwd = std::env::current_dir().unwrap().join("work/project");
        let locations = tool_locations(&json!({"path": "src/main.rs"}), &cwd);
        assert!(locations[0].path.is_absolute());
        assert_eq!(locations[0].path, cwd.join("src/main.rs"));
        assert_eq!(tool_kind("read"), ToolKind::Read);
        assert_eq!(tool_kind("edit"), ToolKind::Edit);
        assert_eq!(tool_kind("bash"), ToolKind::Execute);
    }

    #[test]
    fn edit_results_prefer_structured_diffs() {
        let result = ToolResult {
            content: vec![KissContentBlock::text("edited")],
            details: json!({"diff": "fallback patch"}),
            ..Default::default()
        };
        let diff = Diff {
            path: "/work/main.rs".into(),
            old_text: Some("old".into()),
            new_text: "new".into(),
        };
        let content = tool_content(&result, Some(diff));
        assert!(matches!(content[1], ToolCallContent::Diff(_)));
        assert!(matches!(
            tool_content(&result, None)[1],
            ToolCallContent::Content {
                content: Content::Text {
                    text: "fallback patch"
                }
            }
        ));
    }

    #[test]
    fn model_errors_are_not_reported_as_refusals() {
        assert_eq!(
            prompt_stop_reason(kiss_ai::StopReason::Length, None).unwrap(),
            StopReason::MaxTokens
        );
        assert_eq!(
            prompt_stop_reason(kiss_ai::StopReason::Error, Some("provider failed")).unwrap_err(),
            "provider failed"
        );
    }

    #[test]
    fn every_protocol_version_negotiates_to_stable_v1() {
        let agent = KissAcpAgent::new(SessionOptions::default());
        for version in [0, 1, 2, 65_535] {
            let answer = agent.initialize(&json!({ "protocolVersion": version }));
            assert_eq!(answer.unwrap()["protocolVersion"], 1);
        }
        for params in [
            json!(null),
            json!({}),
            json!({"protocolVersion": "1"}),
            json!({"protocolVersion": 65_536}),
        ] {
            assert_eq!(agent.initialize(&params).unwrap_err().code, -32602);
        }
    }

    #[test]
    fn mcp_declarations_map_without_losing_environment_or_headers() {
        let command = std::env::current_exe().unwrap();
        let servers = json!([
            {
                "name": "local",
                "command": command,
                "args": ["serve"],
                "env": [{"name": "TOKEN", "value": "value"}],
            },
            {
                "type": "http",
                "name": "remote",
                "url": "https://mcp.example.com",
                "headers": [{"name": "X-Key", "value": "1"}],
            },
        ]);
        let servers = acp_mcp_servers(serde_json::from_value(servers).unwrap()).unwrap();
        let server = &servers["local"];
        assert_eq!(server.command.as_deref(), command.to_str());
        assert_eq!(server.args, ["serve"]);
        assert_eq!(server.env["TOKEN"], "value");
        assert_eq!(servers["remote"].headers["X-Key"], "1");
    }

    #[test]
    fn mcp_declarations_reject_relative_commands_and_duplicate_names() {
        let declare = |command: &Path, count| {
            let server = json!({"name": "local", "command": command, "args": [], "env": null});
            let servers = Value::Array(vec![server; count]);
            acp_mcp_servers(serde_json::from_value(servers).unwrap())
        };
        assert_eq!(
            declare(Path::new("tool"), 1).unwrap_err().data,
            Some(json!("MCP command must be absolute: tool"))
        );
        assert_eq!(
            declare(&std::env::current_exe().unwrap(), 2)
                .unwrap_err()
                .data,
            Some(json!("duplicate MCP server name: local"))
        );
    }

    #[tokio::test]
    async fn a_client_streams_a_native_kiss_prompt() {
        let directory = tempfile::tempdir().unwrap();
        let provider = MockProvider::start(directory.path(), MockScript::text("hello from ACP"))
            .await
            .unwrap();
        let agent = agent(&provider, SessionSource::InMemory, directory.path());
        let mut editor = Editor::connect(agent).await;

        let early = editor.ask("session/list", json!({})).await.unwrap_err();
        assert_eq!(early["code"], -32600);
        let initialized = editor
            .ask("initialize", json!({"protocolVersion": 1}))
            .await;
        let capabilities = &initialized.unwrap()["agentCapabilities"];
        assert_eq!(capabilities["loadSession"], false);
        assert_eq!(capabilities["promptCapabilities"]["image"], true);
        assert!(capabilities["sessionCapabilities"].get("list").is_none());
        let unlisted = editor.ask("session/list", json!({})).await.unwrap_err();
        assert_eq!(unlisted["message"], "Method not found");

        let session = editor.open(directory.path()).await;
        let answer = editor
            .ask("session/prompt", prompt(&session, "say hello"))
            .await;
        assert_eq!(answer.unwrap()["stopReason"], "end_turn");
        assert_eq!(editor.text(), "hello from ACP");
    }

    #[tokio::test]
    async fn close_prevents_a_queued_prompt_from_starting() {
        let directory = tempfile::tempdir().unwrap();
        let provider = MockProvider::start(directory.path(), MockScript::text("must not run"))
            .await
            .unwrap();
        let agent = agent(&provider, SessionSource::InMemory, directory.path());
        let probe = agent.clone();
        let mut editor = Editor::connect(agent).await;

        let session = editor.open(directory.path()).await;
        let active = probe.session(&session).unwrap();
        let guard = active.prompt.lock().await;
        let queued = editor
            .start("session/prompt", prompt(&session, "do not start"))
            .await;
        editor
            .ask("session/close", json!({"sessionId": session}))
            .await
            .unwrap();
        drop(guard);
        let error = editor.answer(queued).await;
        let error = error.expect_err("a closed session ran its queued prompt");
        assert_eq!(error["code"], -32002);
        assert!(provider.requests().is_empty());
    }

    #[tokio::test]
    async fn cancel_stops_a_prompt_before_it_starts() {
        let directory = tempfile::tempdir().unwrap();
        let provider = MockProvider::start(directory.path(), MockScript::text("must not run"))
            .await
            .unwrap();
        let agent = agent(&provider, SessionSource::InMemory, directory.path());
        let probe = agent.clone();
        let mut editor = Editor::connect(agent).await;

        let session = editor.open(directory.path()).await;
        let active = probe.session(&session).unwrap();
        let guard = active.prompt.lock().await;
        let queued = editor
            .start("session/prompt", prompt(&session, "do not start"))
            .await;
        let params = json!({"sessionId": session});
        editor
            .send(json!({"jsonrpc": "2.0", "method": "session/cancel", "params": params}))
            .await;
        // Its answer comes after the notification was read.
        editor.ask("session/set_mode", json!({})).await.unwrap_err();
        drop(guard);
        assert_eq!(
            editor.answer(queued).await.unwrap()["stopReason"],
            "cancelled"
        );
        assert!(provider.requests().is_empty());
    }

    #[tokio::test]
    async fn cancellation_returns_the_acp_cancelled_stop_reason() {
        let directory = tempfile::tempdir().unwrap();
        let script = MockScript {
            turns: vec![
                vec![MockTurn::ToolCall {
                    id: "slow".into(),
                    name: "bash".into(),
                    arguments: json!({"command": "sleep 5"}),
                }],
                vec![MockTurn::Text("should not finish".into())],
            ],
        };
        let provider = MockProvider::start(directory.path(), script).await.unwrap();
        let agent = agent(&provider, SessionSource::InMemory, directory.path());
        let mut editor = Editor::connect(agent).await;

        let session = editor.open(directory.path()).await;
        let running = editor
            .start("session/prompt", prompt(&session, "run slowly"))
            .await;
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        let params = json!({"sessionId": session});
        editor
            .send(json!({"jsonrpc": "2.0", "method": "session/cancel", "params": params}))
            .await;
        let answer = editor.answer(running).await.unwrap();
        assert_eq!(answer["stopReason"], "cancelled");
        assert_eq!(editor.text(), "");
    }

    #[tokio::test]
    async fn load_reopens_persistent_history_and_replays_it() {
        let directory = tempfile::tempdir().unwrap();
        let cwd = directory.path();
        let provider = MockProvider::start(cwd, MockScript::text("persisted answer"))
            .await
            .unwrap();
        let agent = agent(&provider, SessionSource::Create, cwd);
        let mut editor = Editor::connect(agent).await;

        let session = editor.open(cwd).await;
        let listed = editor.ask("session/list", json!({"cwd": cwd})).await;
        let listed = &listed.unwrap()["sessions"];
        assert_eq!(listed.as_array().unwrap().len(), 1);
        assert_eq!(listed[0]["sessionId"], *session);
        editor
            .ask("session/prompt", prompt(&session, "persist this"))
            .await
            .unwrap();
        editor
            .ask("session/close", json!({"sessionId": session}))
            .await
            .unwrap();
        editor.updates.clear();

        let params = json!({"sessionId": session, "cwd": cwd, "mcpServers": []});
        editor.ask("session/load", params).await.unwrap();
        assert!(
            editor
                .updates
                .iter()
                .any(|update| update["sessionUpdate"] == "user_message_chunk")
        );
        assert_eq!(editor.text(), "persisted answer");
    }

    #[tokio::test]
    async fn stable_session_list_and_delete_manage_persistent_history() {
        let directory = tempfile::tempdir().unwrap();
        let cwd = directory.path();
        let provider = MockProvider::start(cwd, MockScript::text("listed answer"))
            .await
            .unwrap();
        let agent = agent(&provider, SessionSource::Create, cwd);
        let mut editor = Editor::connect(agent).await;

        let initialized = editor
            .ask("initialize", json!({"protocolVersion": 1}))
            .await;
        let capabilities = &initialized.unwrap()["agentCapabilities"]["sessionCapabilities"];
        assert_eq!(capabilities["list"], json!({}));
        assert_eq!(capabilities["delete"], json!({}));

        let session = editor.open(cwd).await;
        editor
            .ask("session/prompt", prompt(&session, "list this session"))
            .await
            .unwrap();
        let named = json!({"sessionId": session});
        editor.ask("session/close", named.clone()).await.unwrap();

        let listed = editor.ask("session/list", json!({"cwd": cwd})).await;
        let listed = &listed.unwrap()["sessions"];
        assert_eq!(listed.as_array().unwrap().len(), 1);
        assert_eq!(listed[0]["sessionId"], *session);
        assert_eq!(listed[0]["title"], "list this session");
        assert!(listed[0]["updatedAt"].is_string());

        editor.ask("session/delete", named.clone()).await.unwrap();
        editor.ask("session/delete", named).await.unwrap();
        // The parameters can be left out.
        let listed = editor.ask("session/list", Value::Null).await.unwrap();
        assert_eq!(listed, json!({"sessions": []}));
    }

    #[tokio::test]
    async fn stable_config_options_change_model_and_thinking_level() {
        let directory = tempfile::tempdir().unwrap();
        let provider = MockProvider::start(directory.path(), MockScript::text("configured"))
            .await
            .unwrap();
        let mut catalog: Value =
            serde_json::from_str(&std::fs::read_to_string(provider.catalog_path()).unwrap())
                .unwrap();
        catalog["providers"]["mock"]["models"] = ["mock-1", "mock-2"]
            .map(|id| {
                json!({
                    "id": id,
                    "name": id,
                    "reasoning": true,
                    "contextWindow": 128000,
                    "maxTokens": 4096
                })
            })
            .into_iter()
            .collect();
        std::fs::write(provider.catalog_path(), catalog.to_string()).unwrap();
        let agent = agent(&provider, SessionSource::InMemory, directory.path());
        let probe = agent.clone();
        let mut editor = Editor::connect(agent).await;

        let session = editor.open(directory.path()).await;
        for (index, option, value) in [(0, "model", "mock/mock-2"), (1, "thought_level", "high")] {
            let params = json!({"sessionId": session, "configId": option, "value": value});
            let configured = editor.ask("session/set_config_option", params).await;
            let options = &configured.unwrap()["configOptions"];
            assert_eq!(options.as_array().unwrap().len(), 2);
            assert_eq!(options[index]["id"], option);
            assert_eq!(options[index]["currentValue"], value);
        }
        let session = probe.session(&session).unwrap();
        assert_eq!(session.agent.model().id, "mock-2");
        assert_eq!(session.agent.thinking_level(), ThinkingLevel::High);
    }

    #[tokio::test]
    async fn tool_execution_streams_status_location_and_structured_diff() {
        let directory = tempfile::tempdir().unwrap();
        let cwd = directory.path();
        let script = MockScript {
            turns: vec![
                vec![MockTurn::ToolCall {
                    id: "write-1".into(),
                    name: "write".into(),
                    arguments: json!({"path": "created.txt", "content": "from ACP\n"}),
                }],
                vec![MockTurn::Text("done".into())],
            ],
        };
        let provider = MockProvider::start(cwd, script).await.unwrap();
        let agent = agent(&provider, SessionSource::InMemory, cwd);
        let mut editor = Editor::connect(agent).await;

        let session = editor.open(cwd).await;
        editor
            .ask("session/prompt", prompt(&session, "write a file"))
            .await
            .unwrap();
        let file = cwd.join("created.txt");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "from ACP\n");
        let about_call: Vec<&Value> = editor
            .updates
            .iter()
            .filter(|update| update["toolCallId"] == "write-1")
            .collect();
        assert_eq!(about_call[0]["sessionUpdate"], "tool_call");
        assert_eq!(about_call[0]["title"], "Write file");
        assert!(about_call.iter().any(|update| {
            update["status"] == "in_progress" && update["locations"] == json!([{ "path": file }])
        }));
        assert!(about_call.iter().any(|update| {
            update["status"] == "completed"
                && update["content"]
                    .as_array()
                    .is_some_and(|content| content.iter().any(|item| item["type"] == "diff"))
        }));
        assert!(editor.updates.iter().any(|update| {
            update["sessionUpdate"] == "usage_update"
                && update["used"].as_u64() > Some(0)
                && update["size"] == 128_000
        }));
    }

    #[test]
    #[ignore = "performance benchmark"]
    fn acp_translation() {
        let (client, _lines) = Client::new();
        kiss_bench::measure(
            "acp_text_delta_translation",
            20,
            100_000,
            "one delta. No prior-delta copy",
            || {
                let content = Content::Text { text: "delta" };
                send_update(&client, "id", SessionUpdate::AgentMessageChunk { content });
            },
        );
    }
}
