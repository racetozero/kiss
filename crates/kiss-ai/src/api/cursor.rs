//! Cursor Agent provider over HTTP/2 Run or HTTP/1 RunSSE and BidiAppend.

use super::PartialBuilder;
use super::cursor_protocol as wire;
use crate::event::EventSink;
use crate::model::{Model, ModelCost};
use crate::stream::StreamOptions;
use crate::types::{ContentBlock, Context, Message, StopReason, ToolDef, ToolResultMessage};
use anyhow::{Context as _, Result};
use base64::Engine as _;
use futures::{StreamExt as _, future::Either, stream};
use prost::Message as _;
use prost_types::{ListValue, Struct, Value, value};
use sha2::{Digest as _, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

const PROVIDER: &str = "cursor";
const API: &str = "cursor-agent";
const DEFAULT_URL: &str = "https://api2.cursor.sh";
// Cursor gates model access by client version. Track https://cursor.com/install.
const DEFAULT_CLIENT_VERSION: &str = "cli-2026.10.01-e373342";
const RUN_PATH: &str = "/agent.v1.AgentService/Run";
const RUN_SSE_PATH: &str = "/agent.v1.AgentService/RunSSE";
const APPEND_PATH: &str = "/aiserver.v1.BidiService/BidiAppend";
const DEFAULT_MODEL_PATH: &str = "/agent.v1.AgentService/GetDefaultModelForCli";
const MODELS_PATH: &str = "/agent.v1.AgentService/GetUsableModels";
const RESUME_TIMEOUT: Duration = Duration::from_secs(60 * 60);

type RequestSender = mpsc::UnboundedSender<Vec<u8>>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum CursorTransport {
    Auto,
    Http1,
    Http2,
}

impl CursorTransport {
    fn from_env() -> Result<Self> {
        match std::env::var("KISS_CURSOR_TRANSPORT") {
            Err(std::env::VarError::NotPresent) => Ok(Self::Auto),
            Ok(value) => match value.as_str() {
                "auto" => Ok(Self::Auto),
                "http1" => Ok(Self::Http1),
                "http2" => Ok(Self::Http2),
                _ => anyhow::bail!(
                    "KISS_CURSOR_TRANSPORT is '{value}'. Use auto, http1, or http2. Set KISS_CURSOR_TRANSPORT to one of these values or remove it to use auto"
                ),
            },
            Err(_) => anyhow::bail!(
                "KISS_CURSOR_TRANSPORT is not valid text. Use auto, http1, or http2. Remove the variable to use auto"
            ),
        }
    }
}

fn negotiated_transports() -> &'static Mutex<HashMap<String, CursorTransport>> {
    static TRANSPORTS: OnceLock<Mutex<HashMap<String, CursorTransport>>> = OnceLock::new();
    TRANSPORTS.get_or_init(Default::default)
}

async fn select_transport(base_url: &str, token: &str) -> Result<CursorTransport> {
    let mode = CursorTransport::from_env()?;
    if mode != CursorTransport::Auto {
        return Ok(mode);
    }
    if let Some(transport) = negotiated_transports()
        .lock()
        .unwrap()
        .get(base_url)
        .copied()
    {
        return Ok(transport);
    }
    // This unary request contains no agent input. Its HTTP version lets us
    // select a transport without retrying a submitted prompt.
    let response = cursor_request(
        &format!("{base_url}{MODELS_PATH}"),
        token,
        false,
        CursorTransport::Auto,
    )
    .body(wire::GetUsableModelsRequest::default().encode_to_vec())
    .timeout(Duration::from_secs(30))
    .send()
    .await
    .context("Cursor transport selection failed before sending input. Check your connection and trusted proxy certificate, or set KISS_CURSOR_TRANSPORT=http1 if your proxy cannot negotiate HTTP/2")?;
    let transport = if response.version() == http::Version::HTTP_2 {
        CursorTransport::Http2
    } else {
        CursorTransport::Http1
    };
    response
        .bytes()
        .await
        .context("read Cursor transport probe response")?;
    negotiated_transports()
        .lock()
        .unwrap()
        .insert(base_url.into(), transport);
    Ok(transport)
}

struct Resume {
    context: Context,
    options: StreamOptions,
    sink: EventSink,
}

fn pending() -> &'static Mutex<HashMap<String, oneshot::Sender<Resume>>> {
    static PENDING: OnceLock<Mutex<HashMap<String, oneshot::Sender<Resume>>>> = OnceLock::new();
    PENDING.get_or_init(Default::default)
}

/// Stream one Cursor turn. A call after a KISS tool result resumes the saved
/// response stream instead of opening a second run.
pub async fn stream(model: &Model, context: &Context, options: &StreamOptions, sink: EventSink) {
    if let Some(sender) = take_resume(context, options) {
        if sender
            .send(Resume {
                context: context.clone(),
                options: options.clone(),
                sink: sink.clone(),
            })
            .is_err()
        {
            PartialBuilder::new(model, sink).fail(
                "Cursor tool continuation ended before KISS returned its result",
                false,
                model,
            );
        }
        return;
    }

    let Some(token) = options.credential.as_ref().map(|value| value.value()) else {
        PartialBuilder::new(model, sink).fail(
            "Cursor authentication is required. Run `kiss login cursor` or set CURSOR_ACCESS_TOKEN",
            false,
            model,
        );
        return;
    };

    if let Err(error) = run(model, context, options, sink.clone(), token).await {
        PartialBuilder::new(model, sink).fail(
            format!("Cursor request failed: {error:#}"),
            options.cancel.is_cancelled(),
            model,
        );
    }
}

fn take_resume(context: &Context, options: &StreamOptions) -> Option<oneshot::Sender<Resume>> {
    let response_id = context
        .messages
        .iter()
        .rev()
        .find_map(|message| match message {
            Message::Assistant(message) if message.provider == PROVIDER => {
                message.response_id.clone()
            }
            _ => None,
        });
    let mut pending = pending().lock().unwrap();
    let parked = options
        .session_id
        .as_deref()
        .and_then(|key| pending.remove(key))
        .or_else(|| response_id.as_deref().and_then(|key| pending.remove(key)));
    // Only tool results continue the parked run. A new prompt, for example
    // after an abort, starts a new run, and dropping the sender ends the
    // parked one.
    parked.filter(|_| matches!(context.messages.last(), Some(Message::ToolResult(_))))
}

async fn run(
    model: &Model,
    context: &Context,
    initial_options: &StreamOptions,
    sink: EventSink,
    token: &str,
) -> Result<()> {
    let response_id = format!("cursor:{}", Uuid::new_v4());
    let resume_key = initial_options
        .session_id
        .clone()
        .unwrap_or_else(|| response_id.clone());
    let base_url = cursor_url(&model.base_url);
    let transport = tokio::select! {
        transport = select_transport(&base_url, token) => transport?,
        _ = initial_options.cancel.cancelled() => anyhow::bail!("request cancelled"),
    };
    let mut request_model = model.clone();
    let default_details = if model.id == "auto" {
        let details = tokio::select! {
            details = default_model(&base_url, token, transport) => details?,
            _ = initial_options.cancel.cancelled() => anyhow::bail!("request cancelled"),
        };
        request_model.id = details.model_id.clone();
        if !details.display_name.is_empty() {
            request_model.name = details.display_name.clone();
        }
        Some(details)
    } else {
        None
    };
    let mut built = build_request(&request_model, context, initial_options)?;
    if let Some(details) = default_details
        && let Some(wire::agent_client_message::Message::RunRequest(request)) =
            &mut built.message.message
    {
        if let Some(model) = &mut request.requested_model {
            model.max_mode |= details.max_mode.unwrap_or(false);
        }
        request.model_details = Some(details);
    }
    let (request_tx, mut request_rx) = mpsc::unbounded_channel();
    send(&request_tx, built.message)?;
    let (request, uploads) = if transport == CursorTransport::Http1 {
        let request_id = wire::BidiRequestId {
            request_id: Uuid::new_v4().to_string(),
        };
        let append_url = format!("{base_url}{APPEND_PATH}");
        let append_id = request_id.clone();
        let append_token = token.to_owned();
        let uploads = tokio_util::task::AbortOnDropHandle::new(tokio::spawn(async move {
            let mut sequence = 0;
            while let Some(data_binary) = request_rx.recv().await {
                let request = wire::BidiAppendRequest {
                    request_id: Some(append_id.clone()),
                    append_seqno: sequence,
                    data_binary,
                };
                let response =
                    cursor_request(&append_url, &append_token, false, CursorTransport::Http1)
                        .header("x-cursor-streaming", "true")
                        .header("x-request-id", &append_id.request_id)
                        .body(request.encode_to_vec())
                        .timeout(Duration::from_secs(60))
                        .send()
                        .await
                        .with_context(|| format!("send Cursor input to {append_url}"))?;
                let status = response.status();
                let body = response
                    .bytes()
                    .await
                    .context("read Cursor BidiAppend response")?;
                if !status.is_success() {
                    anyhow::bail!(
                        "Cursor BidiAppend returned HTTP {status}: {}. Check that the endpoint and proxy permit Cursor HTTP/1 requests",
                        crate::truncate_err(&String::from_utf8_lossy(&body))
                    );
                }
                sequence += 1;
            }
            Ok::<(), anyhow::Error>(())
        }));
        let request = cursor_request(&format!("{base_url}{RUN_SSE_PATH}"), token, true, transport)
            .header("x-cursor-streaming", "true")
            .header("x-request-id", &request_id.request_id)
            .body(wire::frame(&request_id));
        (
            request,
            Either::Left(async move {
                uploads
                    .await
                    .context("Cursor message upload task stopped")?
            }),
        )
    } else {
        let body_stream = stream::unfold(request_rx, |mut receiver| async move {
            receiver
                .recv()
                .await
                .map(|bytes| (Ok::<_, std::io::Error>(wire::frame_bytes(&bytes)), receiver))
        });
        let request = cursor_request(&format!("{base_url}{RUN_PATH}"), token, true, transport)
            .body(kiss_net::Body::wrap_stream(body_stream));
        (request, Either::Right(std::future::pending::<Result<()>>()))
    };
    tokio::pin!(uploads);
    let response = tokio::select! {
        response = request.send() => response.context("Cursor connection failed. Check the endpoint and proxy. Set KISS_CURSOR_TRANSPORT=http1 if your proxy cannot carry HTTP/2")?,
        result = &mut uploads => {
            result?;
            anyhow::bail!("Cursor message upload ended before the run completed");
        }
        _ = initial_options.cancel.cancelled() => anyhow::bail!("request cancelled"),
    };
    if !response.status().is_success() {
        anyhow::bail!("{}", super::http_error(response).await);
    }

    let mut response_stream = response.bytes_stream();
    let mut decoder = wire::FrameDecoder::default();
    let mut blobs = built.blobs;
    let mut options = initial_options.clone();
    let mut builder = Some(new_builder(model, sink, &response_id));
    let mut text_index = None;
    let mut thinking_index = None;
    let mut heartbeat = tokio::time::interval(Duration::from_secs(5));
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    let drive_result: Result<()> = async {
    loop {
        let chunk = tokio::select! {
            chunk = response_stream.next() => chunk,
            result = &mut uploads => {
                result?;
                anyhow::bail!("Cursor message upload ended before the run completed");
            }
            _ = heartbeat.tick() => {
                send_heartbeat(&request_tx)?;
                continue;
            }
            _ = options.cancel.cancelled() => anyhow::bail!("request cancelled"),
        };
        let Some(chunk) = chunk else {
            let current = builder.as_mut().expect("active Cursor event stream");
            close_blocks(current, &mut text_index, &mut thinking_index);
            builder.take().unwrap().finish(StopReason::Stop, model);
            return Ok(());
        };
        let chunk = chunk.context("read Cursor response")?;
        for (flags, payload) in decoder.push(&chunk)? {
            if flags & wire::END_STREAM_FLAG != 0 {
                let detail = String::from_utf8_lossy(&payload);
                if serde_json::from_slice::<serde_json::Value>(&payload)
                    .is_ok_and(|value| value.get("error").is_none())
                {
                    let current = builder.as_mut().expect("active Cursor event stream");
                    close_blocks(current, &mut text_index, &mut thinking_index);
                    builder.take().unwrap().finish(StopReason::Stop, model);
                    return Ok(());
                }
                anyhow::bail!("stream ended: {}", crate::truncate_err(&detail));
            }
            let message = wire::AgentServerMessage::decode(payload.as_slice())
                .context("decode Cursor server message")?;
            match message.message {
                Some(wire::agent_server_message::Message::InteractionUpdate(update)) => {
                    match update.message {
                        Some(wire::interaction_update::Message::TextDelta(delta)) => {
                            let current = builder.as_mut().expect("active Cursor event stream");
                            if thinking_index.is_some() {
                                end_thinking(current, &mut thinking_index);
                            }
                            let index = *text_index.get_or_insert_with(|| current.begin_text());
                            current.append_text(index, &delta.text);
                        }
                        Some(wire::interaction_update::Message::ThinkingDelta(delta)) => {
                            let current = builder.as_mut().expect("active Cursor event stream");
                            if text_index.is_some() {
                                end_text(current, &mut text_index);
                            }
                            let index =
                                *thinking_index.get_or_insert_with(|| current.begin_thinking());
                            current.append_thinking(index, &delta.text);
                        }
                        Some(wire::interaction_update::Message::TokenDelta(delta)) => {
                            let current = builder.as_mut().expect("active Cursor event stream");
                            current.message.usage.output = current
                                .message
                                .usage
                                .output
                                .saturating_add(delta.tokens.max(0) as u64);
                        }
                        Some(wire::interaction_update::Message::TurnEnded(_)) => {
                            let current = builder.as_mut().expect("active Cursor event stream");
                            close_blocks(current, &mut text_index, &mut thinking_index);
                            builder.take().unwrap().finish(StopReason::Stop, model);
                            return Ok(());
                        }
                        None => {}
                    }
                }
                Some(wire::agent_server_message::Message::KvServerMessage(message)) => {
                    handle_kv(message, &mut blobs, &request_tx)?;
                }
                Some(wire::agent_server_message::Message::ExecServerMessage(exec)) => {
                    if matches!(exec.message, Some(wire::exec_server_message::Message::RequestContextArgs(_))) {
                        let rules = context.system_prompt.as_deref().filter(|prompt| !prompt.trim().is_empty()).map(|prompt| wire::CursorRule {
                            full_path: "/kiss/system-prompt.mdc".into(),
                            content: prompt.into(),
                            rule_type: Some(wire::CursorRuleType { global: Some(wire::CursorRuleTypeGlobal {}) }),
                            source: 2, // CursorRuleSource.USER
                        }).into_iter().collect();
                        // Cursor takes the workspace from this reply, not from the run
                        // request. Without it Cursor tells the model that the workspace
                        // is `none`, and the model then refuses to edit files.
                        let cwd = std::env::current_dir()
                            .ok()
                            .map(|path| path.to_string_lossy().into_owned());
                        send(&request_tx, wire::AgentClientMessage {
                            message: Some(wire::agent_client_message::Message::ExecClientMessage(wire::ExecClientMessage {
                                id: exec.id,
                                exec_id: exec.exec_id,
                                message: Some(wire::exec_client_message::Message::RequestContextResult(wire::RequestContextResult {
                                    success: Some(wire::RequestContextSuccess {
                                        request_context: Some(wire::RequestContext {
                                            rules,
                                            env: Some(wire::RequestContextEnv {
                                                os_version: std::env::consts::OS.into(),
                                                workspace_paths: cwd.iter().cloned().collect(),
                                                shell: std::env::var("SHELL").unwrap_or_default(),
                                                process_working_directory: cwd,
                                            }),
                                            tools: context.tools.iter().map(mcp_tool).collect::<Result<Vec<_>>>()?,
                                        }),
                                    }),
                                })),
                            })),
                        })?;
                        send_exec_close(&request_tx, exec.id)?;
                        continue;
                    }
                    if matches!(exec.message, Some(wire::exec_server_message::Message::McpState(_))) {
                        // The model looks up the KISS server before it calls its tools.
                        // Without an answer it spends a step on the error.
                        send(&request_tx, wire::AgentClientMessage {
                            message: Some(wire::agent_client_message::Message::ExecClientMessage(wire::ExecClientMessage {
                                id: exec.id,
                                exec_id: exec.exec_id,
                                message: Some(wire::exec_client_message::Message::McpStateResult(wire::McpStateExecResult {
                                    success: Some(wire::McpStateSuccess {
                                        servers: vec![wire::McpStateServer {
                                            server_name: "kiss".into(),
                                            server_identifier: "kiss".into(),
                                            tools: context.tools.iter().map(mcp_tool).collect::<Result<Vec<_>>>()?,
                                        }],
                                    }),
                                })),
                            })),
                        })?;
                        send_exec_close(&request_tx, exec.id)?;
                        continue;
                    }
                    let has_tool = |name: &str| context.tools.iter().any(|tool| tool.name == name);
                    // Native Grep and Ls use the KISS tool when it is enabled. The default
                    // tool set has only bash, so they fall back to rg and ls, which print
                    // the same line formats.
                    let shell_fallback = |name: &str| !has_tool(name) && has_tool("bash") && !cfg!(windows);
                    let quote = |value: &str| format!("'{}'", value.replace('\'', "'\\''"));
                    let (tool_name, mut call_id, arguments, reply) = match exec.message {
                        Some(wire::exec_server_message::Message::McpArgs(args)) => {
                            let name = strip_tool_prefix(if args.tool_name.is_empty() { &args.name } else { &args.tool_name }).to_owned();
                            (name, args.tool_call_id, decode_arguments(args.args)?, NativeReply::Mcp)
                        }
                        Some(wire::exec_server_message::Message::Shell(args)) => {
                            let call_id = args.tool_call_id.clone();
                            ("bash".into(), call_id, shell_arguments(&args), NativeReply::Shell { args, streamed: false })
                        }
                        Some(wire::exec_server_message::Message::ShellStream(args)) => {
                            let call_id = args.tool_call_id.clone();
                            ("bash".into(), call_id, shell_arguments(&args), NativeReply::Shell { args, streamed: true })
                        }
                        Some(wire::exec_server_message::Message::Read(args)) => read_call(args),
                        Some(wire::exec_server_message::Message::Write(args)) => {
                            let content = if args.file_bytes.is_empty() {
                                args.file_text
                            } else if let Ok(text) = String::from_utf8(args.file_bytes) {
                                text
                            } else {
                                send_exec_throw(&request_tx, exec.id, "Cursor asked KISS to write binary data, but the KISS write tool writes text only. Write the file with a shell command instead")?;
                                continue;
                            };
                            let reply = NativeReply::Write { path: args.path.clone(), lines: content.lines().count() as i32, size: content.len() as i32 };
                            ("write".into(), args.tool_call_id, serde_json::json!({"path": args.path, "content": content}), reply)
                        }
                        Some(wire::exec_server_message::Message::Grep(args)) => {
                            let context_lines = [args.context, args.context_before, args.context_after].into_iter().flatten().filter(|value| *value > 0).max();
                            let limit = args.head_limit.filter(|value| *value > 0);
                            let mode = args.output_mode.as_deref().unwrap_or("content");
                            // Cursor's Glob tool arrives as a Grep with no pattern: list files.
                            if args.pattern.is_empty() && has_tool("find") {
                                let mut arguments = serde_json::json!({"pattern": args.glob.as_deref().unwrap_or("*")});
                                if let Some(path) = &args.path { arguments["path"] = path.clone().into(); }
                                if let Some(limit) = limit { arguments["limit"] = limit.into(); }
                                ("find".into(), args.tool_call_id.clone(), arguments, NativeReply::Grep(args))
                            } else if args.pattern.is_empty() && shell_fallback("find") {
                                // An explicit glob such as `**/*` makes rg include hidden paths; keep `.git` out.
                                let glob = args.glob.as_ref().map(|glob| format!(" --glob {} --glob '!.git'", quote(glob))).unwrap_or_default();
                                let command = format!("rg --files --color=never{glob} -- {} | head -n {}", quote(args.path.as_deref().unwrap_or(".")), limit.unwrap_or(1000));
                                ("bash".into(), args.tool_call_id.clone(), serde_json::json!({"command": command}), NativeReply::Grep(args))
                            } else if shell_fallback("grep") {
                                let mut command = String::from(match mode {
                                    "files_with_matches" => "rg --files-with-matches --color=never",
                                    "count" => "rg --count --with-filename --color=never",
                                    _ => "rg --line-number --no-heading --with-filename --color=never",
                                });
                                if args.case_insensitive == Some(true) { command.push_str(" --ignore-case"); }
                                if let Some(lines) = context_lines { command.push_str(&format!(" --context {lines}")); }
                                if let Some(glob) = &args.glob { command.push_str(&format!(" --glob {} --glob '!.git'", quote(glob))); }
                                command.push_str(&format!(" -- {} {} | head -n {}", quote(&args.pattern), quote(args.path.as_deref().unwrap_or(".")), limit.unwrap_or(1000)));
                                ("bash".into(), args.tool_call_id.clone(), serde_json::json!({"command": command}), NativeReply::Grep(args))
                            } else {
                                let mut arguments = serde_json::json!({"pattern": args.pattern});
                                if let Some(path) = &args.path { arguments["path"] = path.clone().into(); }
                                if let Some(glob) = &args.glob { arguments["glob"] = glob.clone().into(); }
                                if args.case_insensitive == Some(true) { arguments["ignoreCase"] = true.into(); }
                                if let Some(lines) = context_lines { arguments["context"] = lines.into(); }
                                if let Some(limit) = limit { arguments["limit"] = limit.into(); }
                                ("grep".into(), args.tool_call_id.clone(), arguments, NativeReply::Grep(args))
                            }
                        }
                        Some(wire::exec_server_message::Message::Ls(args)) => {
                            let path = if args.path.is_empty() { ".".to_string() } else { args.path };
                            if shell_fallback("ls") {
                                ("bash".into(), args.tool_call_id, serde_json::json!({"command": format!("ls -1Ap -- {}", quote(&path))}), NativeReply::Ls(path))
                            } else {
                                ("ls".into(), args.tool_call_id, serde_json::json!({"path": path}), NativeReply::Ls(path))
                            }
                        }
                        _ => {
                            send_exec_throw(&request_tx, exec.id, "This Cursor-native tool is not supported by KISS. Use the registered mcp_kiss tools instead")?;
                            continue;
                        }
                    };
                    if !context.tools.iter().any(|tool| tool.name == tool_name) {
                        send_exec_throw(
                            &request_tx,
                            exec.id,
                            &format!("Cursor requested {tool_name}, but this KISS tool is disabled. Enable it with --tools {tool_name} or select an enabled tool"),
                        )?;
                        continue;
                    }
                    let current = builder.as_mut().expect("active Cursor event stream");
                    close_blocks(current, &mut text_index, &mut thinking_index);
                    if call_id.is_empty() { call_id = Uuid::new_v4().to_string(); }
                    if matches!(reply, NativeReply::Shell { streamed: true, .. }) {
                        send(&request_tx, wire::AgentClientMessage {
                            message: Some(wire::agent_client_message::Message::ExecClientMessage(wire::ExecClientMessage {
                                id: exec.id, exec_id: exec.exec_id.clone(),
                                message: Some(wire::exec_client_message::Message::ShellStream(wire::ShellStream {
                                    event: Some(wire::shell_stream::Event::Start(wire::ShellStreamStart {})),
                                })),
                            })),
                        })?;
                    }
                    let index = current.begin_tool_call(call_id.clone(), tool_name);
                    current.end_tool_call(index, Some(arguments));
                    let (resume_tx, mut resume_rx) = oneshot::channel();
                    pending()
                        .lock()
                        .unwrap()
                        .insert(resume_key.clone(), resume_tx);
                    builder.take().unwrap().finish(StopReason::ToolUse, model);
                    // A tool or approval can outlive the workspace's liveness window.
                    // Keep both the run and this exec alive until KISS returns its result.
                    let mut exec_heartbeat = tokio::time::interval(Duration::from_secs(3));
                    exec_heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                    let resume_deadline = tokio::time::sleep(RESUME_TIMEOUT);
                    tokio::pin!(resume_deadline);
                    let resumed = loop {
                        tokio::select! {
                            result = &mut resume_rx => break result.context("Cursor tool continuation was dropped")?,
                            result = &mut uploads => {
                                result?;
                                anyhow::bail!("Cursor message upload ended before the run completed");
                            }
                            _ = heartbeat.tick() => send_heartbeat(&request_tx)?,
                            _ = exec_heartbeat.tick() => {
                                send(&request_tx, wire::AgentClientMessage {
                                    message: Some(wire::agent_client_message::Message::ExecClientControlMessage(
                                        wire::ExecClientControlMessage {
                                            message: Some(wire::exec_client_control_message::Message::Heartbeat(
                                                wire::ExecClientHeartbeat { id: exec.id },
                                            )),
                                        },
                                    )),
                                })?;
                            }
                            _ = &mut resume_deadline => anyhow::bail!("Cursor tool continuation timed out"),
                            _ = options.cancel.cancelled() => anyhow::bail!("request cancelled"),
                        }
                    };
                    options = resumed.options;
                    builder = Some(new_builder(model, resumed.sink, &response_id));
                    let result =
                        find_tool_result(&resumed.context, &call_id).with_context(|| {
                            format!("KISS returned no result for Cursor tool call {call_id}")
                        })?;
                    let native = |message| send(&request_tx, wire::AgentClientMessage {
                        message: Some(wire::agent_client_message::Message::ExecClientMessage(wire::ExecClientMessage {
                            id: exec.id, exec_id: exec.exec_id.clone(), message: Some(message),
                        })),
                    });
                    match reply {
                        NativeReply::Mcp => send_tool_result(&request_tx, exec.id, exec.exec_id.clone(), result)?,
                        NativeReply::Shell { args, streamed } => send_shell_result(&request_tx, exec.id, exec.exec_id.clone(), args, streamed, result)?,
                        NativeReply::Read { path, max_chars, range_applied } => native(wire::exec_client_message::Message::ReadResult(read_result(
                            path,
                            max_chars,
                            range_applied,
                            result,
                            &std::env::current_dir().unwrap_or_default(),
                        )))?,
                        NativeReply::Write { path, lines, size } => native(wire::exec_client_message::Message::WriteResult(wire::WriteResult {
                            result: Some(if result.is_error {
                                wire::write_result::Result::Error(wire::WriteError { path, error: tool_result_text(result) })
                            } else {
                                wire::write_result::Result::Success(wire::WriteSuccess { path, lines_created: lines, file_size: size })
                            }),
                        }))?,
                        NativeReply::Grep(args) => native(wire::exec_client_message::Message::GrepResult(grep_result(&args, result, &std::env::current_dir().unwrap_or_default())))?,
                        NativeReply::Ls(path) => native(wire::exec_client_message::Message::LsResult(ls_result(&path, result, &std::env::current_dir().unwrap_or_default())))?,
                    }
                    send_exec_close(&request_tx, exec.id)?;
                    text_index = None;
                    thinking_index = None;
                }
                Some(wire::agent_server_message::Message::InteractionQuery(query)) => {
                    use wire::interaction_query::Query;
                    use wire::interaction_response::Result as Reply;

                    let approved = || wire::InteractionPermission {
                        result: Some(wire::interaction_permission::Result::Approved(wire::EmptyInteractionQuery {})),
                    };
                    let rejection = || wire::InteractionRejection {
                        reason: "Cursor requested a native interaction that KISS cannot perform. Use the registered mcp_kiss tools or ask the user in your reply".into(),
                    };
                    let result = match query.query {
                        Some(Query::WebSearch(_)) => Reply::WebSearch(approved()),
                        Some(Query::ExaSearch(_)) => Reply::ExaSearch(approved()),
                        Some(Query::ExaFetch(_)) => Reply::ExaFetch(approved()),
                        Some(Query::WebFetch(_)) => Reply::WebFetch(approved()),
                        Some(Query::AskQuestion(_)) => Reply::AskQuestion(wire::QuestionInteractionResponse {
                            result: Some(wire::QuestionInteractionResult { rejected: Some(rejection()) }),
                        }),
                        Some(Query::SwitchMode(_)) => Reply::SwitchMode(wire::InteractionPermission {
                            result: Some(wire::interaction_permission::Result::Rejected(rejection())),
                        }),
                        Some(Query::CreatePlan(_)) => Reply::CreatePlan(wire::PlanInteractionResponse {
                            result: Some(wire::PlanInteractionResult { error: Some(rejection()) }),
                        }),
                        Some(Query::SetupVm(_)) => anyhow::bail!("Cursor requested VM setup (query {}). KISS runs tools on your machine. Ask Cursor to use the registered mcp_kiss tools instead of a VM", query.id),
                        None => anyhow::bail!("Cursor sent an unknown interaction type (query {}). KISS supports web search and fetch permissions. Ask Cursor to use the registered mcp_kiss tools instead", query.id),
                    };
                    send(&request_tx, wire::AgentClientMessage {
                        message: Some(wire::agent_client_message::Message::InteractionResponse(wire::InteractionResponse {
                            id: query.id, result: Some(result),
                        })),
                    })?;
                }
                Some(wire::agent_server_message::Message::ConversationCheckpointUpdate(_))
                | None => {}
            }
        }
    }
    }.await;
    // Remove only this run's parked sender. A newer run under the same
    // session key may have parked its own by now.
    let mut parked = pending().lock().unwrap();
    if parked
        .get(&resume_key)
        .is_some_and(oneshot::Sender::is_closed)
    {
        parked.remove(&resume_key);
    }
    drop(parked);
    if let Err(error) = drive_result
        && let Some(builder) = builder
    {
        builder.fail(
            format!("Cursor request failed: {error:#}"),
            options.cancel.is_cancelled(),
            model,
        );
    }
    Ok(())
}

async fn default_model(
    base_url: &str,
    token: &str,
    transport: CursorTransport,
) -> Result<wire::ModelDetails> {
    let response = cursor_request(&format!("{base_url}{DEFAULT_MODEL_PATH}"), token, false, transport)
        .body(Vec::new())
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .context("Cursor default model lookup failed before sending input. Check your connection or choose a concrete Cursor model with /model")?;
    let status = response.status();
    let bytes = response
        .bytes()
        .await
        .context("read Cursor default model response")?;
    if !status.is_success() {
        anyhow::bail!(
            "Cursor default model lookup returned HTTP {status}: {}. Choose a concrete Cursor model with /model",
            crate::truncate_err(&String::from_utf8_lossy(&bytes))
        );
    }
    wire::GetDefaultModelForCliResponse::decode(bytes.as_ref())
        .context("decode Cursor default model response")?
        .model
        .filter(|model| !model.model_id.trim().is_empty() && model.model_id != "auto")
        .context("Cursor returned no valid default model for cursor/auto. Choose a concrete Cursor model with /model")
}

fn new_builder(model: &Model, sink: EventSink, response_id: &str) -> PartialBuilder {
    let mut builder = PartialBuilder::new(model, sink);
    builder.message.response_id = Some(response_id.to_string());
    builder.start();
    builder
}

fn close_blocks(
    builder: &mut PartialBuilder,
    text_index: &mut Option<usize>,
    thinking_index: &mut Option<usize>,
) {
    end_text(builder, text_index);
    end_thinking(builder, thinking_index);
}

fn end_text(builder: &mut PartialBuilder, index: &mut Option<usize>) {
    if let Some(index) = index.take() {
        builder.end_text(index);
    }
}

fn end_thinking(builder: &mut PartialBuilder, index: &mut Option<usize>) {
    if let Some(index) = index.take() {
        builder.end_thinking(index);
    }
}

fn cursor_request(
    url: &str,
    token: &str,
    streaming: bool,
    transport: CursorTransport,
) -> kiss_net::RequestBuilder {
    static HTTP1: OnceLock<kiss_net::Client> = OnceLock::new();
    static NEGOTIATED: OnceLock<kiss_net::Client> = OnceLock::new();
    let slot = if transport == CursorTransport::Http1 {
        &HTTP1
    } else {
        &NEGOTIATED
    };
    let client = slot.get_or_init(|| {
        let builder = kiss_net::client()
            .redirect(kiss_net::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(30))
            .pool_idle_timeout(Duration::from_secs(90));
        let builder = if transport == CursorTransport::Http1 {
            builder.http1_only()
        } else {
            builder
        };
        builder
            .build()
            .expect("the settings of the client are valid")
    });
    let request = client.post(url);
    // Hyper rejects an H1 connection before sending an H2-only request.
    // Never send the bidirectional Run body through HTTP/1.
    let request = if transport == CursorTransport::Http2 {
        request.version(http::Version::HTTP_2)
    } else {
        request
    };
    request
        .header(
            "content-type",
            if streaming {
                "application/connect+proto"
            } else {
                "application/proto"
            },
        )
        .header("connect-protocol-version", "1")
        .header("authorization", format!("Bearer {token}"))
        .header("x-ghost-mode", "true")
        .header("x-cursor-client-type", "cli")
        .header(
            "x-cursor-client-version",
            std::env::var("KISS_CURSOR_CLIENT_VERSION")
                .unwrap_or_else(|_| DEFAULT_CLIENT_VERSION.into()),
        )
        .header("x-request-id", Uuid::new_v4().to_string())
}

fn cursor_url(model_url: &str) -> String {
    std::env::var("KISS_CURSOR_URL")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| {
            if model_url.is_empty() {
                DEFAULT_URL.into()
            } else {
                model_url.into()
            }
        })
        .trim_end_matches('/')
        .to_string()
}

fn send(sender: &RequestSender, message: wire::AgentClientMessage) -> Result<()> {
    sender
        .send(message.encode_to_vec())
        .map_err(|_| anyhow::anyhow!("Cursor message upload closed"))
}

fn send_heartbeat(sender: &RequestSender) -> Result<()> {
    send(
        sender,
        wire::AgentClientMessage {
            message: Some(wire::agent_client_message::Message::ClientHeartbeat(
                wire::ClientHeartbeat {},
            )),
        },
    )
}

fn send_exec_throw(sender: &RequestSender, id: u32, error: &str) -> Result<()> {
    send(
        sender,
        wire::AgentClientMessage {
            message: Some(
                wire::agent_client_message::Message::ExecClientControlMessage(
                    wire::ExecClientControlMessage {
                        message: Some(wire::exec_client_control_message::Message::Throw(
                            wire::ExecClientThrow {
                                id,
                                error: error.into(),
                            },
                        )),
                    },
                ),
            ),
        },
    )
}

fn handle_kv(
    message: wire::KvServerMessage,
    blobs: &mut HashMap<Vec<u8>, Vec<u8>>,
    sender: &RequestSender,
) -> Result<()> {
    use wire::kv_client_message::Message as Reply;
    use wire::kv_server_message::Message as Request;
    let reply = match message.message {
        Some(Request::GetBlobArgs(args)) => Reply::GetBlobResult(wire::GetBlobResult {
            blob_data: blobs.get(&args.blob_id).cloned(),
        }),
        Some(Request::SetBlobArgs(args)) => {
            blobs.insert(args.blob_id, args.blob_data);
            Reply::SetBlobResult(wire::SetBlobResult {})
        }
        None => return Ok(()),
    };
    send(
        sender,
        wire::AgentClientMessage {
            message: Some(wire::agent_client_message::Message::KvClientMessage(
                wire::KvClientMessage {
                    id: message.id,
                    message: Some(reply),
                },
            )),
        },
    )
}

fn send_shell_result(
    sender: &RequestSender,
    id: u32,
    exec_id: String,
    args: wire::ShellArgs,
    streamed: bool,
    result: &ToolResultMessage,
) -> Result<()> {
    let output = tool_result_text(result);
    let outcome = wire::ShellOutcome {
        command: args.command,
        working_directory: args.working_directory,
        exit_code: if result.is_error { 1 } else { 0 },
        stdout: if result.is_error {
            String::new()
        } else {
            output.clone()
        },
        stderr: if result.is_error {
            output
        } else {
            String::new()
        },
    };
    if streamed {
        let mut events = Vec::new();
        if !outcome.stdout.is_empty() {
            events.push(wire::shell_stream::Event::Stdout(wire::ShellStreamOutput {
                data: outcome.stdout.clone(),
            }));
        }
        if !outcome.stderr.is_empty() {
            events.push(wire::shell_stream::Event::Stderr(wire::ShellStreamOutput {
                data: outcome.stderr.clone(),
            }));
        }
        events.push(wire::shell_stream::Event::Exit(wire::ShellStreamExit {
            code: outcome.exit_code as u32,
            cwd: outcome.working_directory.clone(),
        }));
        for event in events {
            send(
                sender,
                wire::AgentClientMessage {
                    message: Some(wire::agent_client_message::Message::ExecClientMessage(
                        wire::ExecClientMessage {
                            id,
                            exec_id: exec_id.clone(),
                            message: Some(wire::exec_client_message::Message::ShellStream(
                                wire::ShellStream { event: Some(event) },
                            )),
                        },
                    )),
                },
            )?;
        }
    }
    let outcome = if result.is_error {
        wire::shell_result::Result::Failure(outcome)
    } else {
        wire::shell_result::Result::Success(outcome)
    };
    send(
        sender,
        wire::AgentClientMessage {
            message: Some(wire::agent_client_message::Message::ExecClientMessage(
                wire::ExecClientMessage {
                    id,
                    exec_id,
                    message: Some(wire::exec_client_message::Message::ShellResult(
                        wire::ShellResult {
                            result: Some(outcome),
                        },
                    )),
                },
            )),
        },
    )?;
    Ok(())
}

/// The result format a parked Cursor request expects once KISS returns the tool result.
enum NativeReply {
    Mcp,
    Shell {
        args: wire::ShellArgs,
        streamed: bool,
    },
    Read {
        path: String,
        max_chars: Option<u32>,
        range_applied: bool,
    },
    Write {
        path: String,
        lines: i32,
        size: i32,
    },
    Grep(wire::GrepArgs),
    Ls(String),
}

fn shell_arguments(args: &wire::ShellArgs) -> serde_json::Value {
    let mut arguments = serde_json::json!({"command": args.command});
    if !args.working_directory.is_empty() {
        arguments["cwd"] = args.working_directory.clone().into();
    }
    if let Some(timeout) = [Some(args.timeout), args.hard_timeout]
        .into_iter()
        .flatten()
        .filter(|value| *value > 0)
        .min()
    {
        arguments["timeout"] = (f64::from(timeout) / 1000.0).into();
    }
    arguments
}

fn read_call(args: wire::ReadArgs) -> (String, String, serde_json::Value, NativeReply) {
    let mut arguments = serde_json::json!({"path": args.path});
    if let Some(offset) = args.offset.filter(|value| *value > 0) {
        arguments["offset"] = offset.into();
    }
    if let Some(limit) = args.limit.filter(|value| *value > 0) {
        arguments["limit"] = limit.into();
    }
    let range_applied = arguments.get("offset").is_some() || arguments.get("limit").is_some();
    (
        "read".into(),
        args.tool_call_id,
        arguments,
        NativeReply::Read {
            path: args.path,
            max_chars: args.max_chars.filter(|value| *value > 0),
            range_applied,
        },
    )
}

fn read_result(
    path: String,
    max_chars: Option<u32>,
    range_applied: bool,
    result: &ToolResultMessage,
    cwd: &std::path::Path,
) -> wire::ReadResult {
    use wire::read_result::Result as Reply;
    use wire::read_success::Output;
    if result.is_error {
        return wire::ReadResult {
            result: Some(Reply::Error(wire::ReadError {
                path,
                error: tool_result_text(result),
            })),
        };
    }
    let image = result.content.iter().find_map(|block| match block {
        ContentBlock::Image { data, .. } => {
            base64::engine::general_purpose::STANDARD.decode(data).ok()
        }
        _ => None,
    });
    let mut truncated = false;
    let output = match image {
        Some(data) => Output::Data(data),
        None => {
            let mut text = tool_result_text(result);
            // Cursor's Read returns bare file text and reports a cut in
            // `truncated`. KISS's "Use offset=N to continue" notice reads as
            // an instruction, and the model then pages through the whole file.
            if let Some((content, notice)) = text.rsplit_once("\n\n[")
                && notice.ends_with("to continue.]")
                && (notice.starts_with("Showing lines ")
                    || notice.starts_with("More lines remain."))
            {
                text.truncate(content.len());
                truncated = true;
            }
            if let Some((end, _)) =
                max_chars.and_then(|limit| text.char_indices().nth(limit as usize))
            {
                text.truncate(end);
                truncated = true;
            }
            Output::Content(text)
        }
    };
    let file = std::fs::read(cwd.join(&path)).unwrap_or_default();
    let total_lines = match &output {
        Output::Content(_) => {
            file.iter().filter(|byte| **byte == b'\n').count()
                + usize::from(!file.is_empty() && !file.ends_with(b"\n"))
        }
        Output::Data(_) => 0,
    } as i32;
    wire::ReadResult {
        result: Some(Reply::Success(wire::ReadSuccess {
            file_size: file.len() as i64,
            path,
            output: Some(output),
            total_lines,
            truncated,
            range_applied,
        })),
    }
}

/// Splits KISS grep or rg output into match and context lines. A line is
/// `path:line:text` for a match and `path-line-text` for context; KISS adds
/// notices after a blank line. A candidate path counts only when it names a
/// file, so `-` or `:` inside a file name or a line does not split it wrongly.
fn grep_lines(
    output: &str,
    cwd: &std::path::Path,
) -> (Vec<(String, wire::GrepContentMatch)>, bool) {
    let (body, notices) = output.split_once("\n\n").unwrap_or((output, ""));
    let mut is_file = HashMap::<&str, bool>::new();
    let mut lines = Vec::new();
    for line in body.lines() {
        let parsed =
            [(':', false), ('-', true)]
                .into_iter()
                .find_map(|(separator, is_context_line)| {
                    line.match_indices(separator).find_map(|(index, _)| {
                        let path = &line[..index];
                        let rest = &line[index + 1..];
                        let digits = rest.find(|c: char| !c.is_ascii_digit())?;
                        let line_number = rest[..digits].parse().ok()?;
                        let content = rest[digits..].strip_prefix(separator)?;
                        let exists = *is_file
                            .entry(path)
                            .or_insert_with(|| cwd.join(path).is_file());
                        exists.then(|| {
                            (
                                path.to_string(),
                                wire::GrepContentMatch {
                                    line_number,
                                    content: content.into(),
                                    is_context_line,
                                },
                            )
                        })
                    })
                });
        lines.extend(parsed);
    }
    (lines, !notices.trim().is_empty())
}

fn grep_result(
    args: &wire::GrepArgs,
    result: &ToolResultMessage,
    cwd: &std::path::Path,
) -> wire::GrepResult {
    use wire::grep_union_result::Result as Union;
    let text = tool_result_text(result);
    if result.is_error {
        return wire::GrepResult {
            result: Some(wire::grep_result::Result::Error(wire::GrepError {
                error: text,
            })),
        };
    }
    let (lines, client_truncated) = grep_lines(&text, cwd);
    // `rg --files`, `rg -l` and the find tool print bare paths; `rg --count`
    // prints `path:N`. The find tool's paths are relative to the search path.
    // Joined with `/`, not Path::join, so Windows sends the same paths as the
    // find tool and Cursor.
    let base = args.path.as_deref().unwrap_or("").trim_end_matches('/');
    let mut paths: Vec<String> = Vec::new();
    let mut path_counts: Vec<wire::GrepFileCount> = Vec::new();
    for line in text
        .split_once("\n\n")
        .map_or(text.as_str(), |(body, _)| body)
        .lines()
    {
        if let Some((file, count)) = line.rsplit_once(':')
            && let Ok(count) = count.parse()
            && cwd.join(file).is_file()
        {
            path_counts.push(wire::GrepFileCount {
                file: file.trim_start_matches("./").into(),
                count,
            });
        } else if let Some(file) = std::iter::once(line.to_string())
            .chain((!base.is_empty()).then(|| format!("{base}/{line}")))
            .find(|file| !line.is_empty() && cwd.join(file).is_file())
        {
            paths.push(file.trim_start_matches("./").into());
        }
    }
    // A missing rg or a bad pattern prints text that holds no match lines.
    // Report it as an error instead of an empty success.
    if lines.is_empty()
        && paths.is_empty()
        && path_counts.is_empty()
        && !matches!(
            text.trim(),
            "" | "No matches found" | "No files found" | "(no output)"
        )
    {
        return wire::GrepResult {
            result: Some(wire::grep_result::Result::Error(wire::GrepError {
                error: text,
            })),
        };
    }
    let total_matches = lines
        .iter()
        .filter(|(_, line)| !line.is_context_line)
        .count() as i32;
    let mut files: Vec<wire::GrepFileMatch> = Vec::new();
    for (file, line) in lines {
        match files.last_mut() {
            Some(last) if last.file == file => last.matches.push(line),
            _ => files.push(wire::GrepFileMatch {
                file,
                matches: vec![line],
            }),
        }
    }
    let output_mode = args.output_mode.clone().unwrap_or_else(|| "content".into());
    let union = match output_mode.as_str() {
        "files_with_matches" => {
            let mut names: Vec<String> = Vec::new();
            for file in &files {
                if !names.contains(&file.file)
                    && file.matches.iter().any(|line| !line.is_context_line)
                {
                    names.push(file.file.clone());
                }
            }
            names.extend(paths);
            Union::Files(wire::GrepFilesResult {
                total_files: names.len() as i32,
                files: names,
                client_truncated,
            })
        }
        "count" => {
            let mut counts = path_counts;
            for file in &files {
                let count = file
                    .matches
                    .iter()
                    .filter(|line| !line.is_context_line)
                    .count() as i32;
                match counts.iter_mut().find(|entry| entry.file == file.file) {
                    Some(entry) => entry.count += count,
                    None => counts.push(wire::GrepFileCount {
                        file: file.file.clone(),
                        count,
                    }),
                }
            }
            Union::Count(wire::GrepCountResult {
                total_files: counts.len() as i32,
                total_matches: counts.iter().map(|entry| entry.count).sum(),
                counts,
                client_truncated,
            })
        }
        _ => Union::Content(wire::GrepContentResult {
            total_lines: files.iter().map(|file| file.matches.len() as i32).sum(),
            total_matched_lines: total_matches,
            matches: files,
            client_truncated,
        }),
    };
    let workspace = cwd.to_string_lossy().into_owned();
    wire::GrepResult {
        result: Some(wire::grep_result::Result::Success(wire::GrepSuccess {
            pattern: args.pattern.clone(),
            path: args.path.clone().unwrap_or_else(|| workspace.clone()),
            output_mode,
            workspace_results: HashMap::from([(
                workspace,
                wire::GrepUnionResult {
                    result: Some(union),
                },
            )]),
        })),
    }
}

fn ls_result(path: &str, result: &ToolResultMessage, cwd: &std::path::Path) -> wire::LsResult {
    let text = tool_result_text(result);
    if result.is_error {
        return wire::LsResult {
            result: Some(wire::ls_result::Result::Error(wire::LsError {
                path: path.into(),
                error: text,
            })),
        };
    }
    let root = cwd.join(path);
    let body = text
        .split_once("\n\n")
        .map_or(text.as_str(), |(body, _)| body);
    let mut node = wire::LsDirectoryTreeNode {
        abs_path: root.to_string_lossy().into_owned(),
        children_were_processed: true,
        ..Default::default()
    };
    for entry in body
        .lines()
        .filter(|line| !line.is_empty() && *line != "(empty directory)")
    {
        match entry.strip_suffix('/') {
            Some(directory) => node.children_dirs.push(wire::LsDirectoryTreeNode {
                abs_path: root.join(directory).to_string_lossy().into_owned(),
                ..Default::default()
            }),
            None => node
                .children_files
                .push(wire::LsFile { name: entry.into() }),
        }
    }
    node.num_files = node.children_files.len() as i32;
    wire::LsResult {
        result: Some(wire::ls_result::Result::Success(wire::LsSuccess {
            directory_tree_root: Some(node),
        })),
    }
}

fn send_exec_close(sender: &RequestSender, id: u32) -> Result<()> {
    send(
        sender,
        wire::AgentClientMessage {
            message: Some(
                wire::agent_client_message::Message::ExecClientControlMessage(
                    wire::ExecClientControlMessage {
                        message: Some(wire::exec_client_control_message::Message::StreamClose(
                            wire::ExecClientStreamClose { id },
                        )),
                    },
                ),
            ),
        },
    )
}

fn send_tool_result(
    sender: &RequestSender,
    id: u32,
    exec_id: String,
    result: &ToolResultMessage,
) -> Result<()> {
    let mut content = Vec::new();
    for block in &result.content {
        let item = match block {
            ContentBlock::Text { text, .. } => {
                wire::mcp_tool_result_content_item::Content::Text(wire::McpTextContent {
                    text: text.clone(),
                })
            }
            ContentBlock::Image { data, mime_type } => {
                wire::mcp_tool_result_content_item::Content::Image(wire::McpImageContent {
                    data: base64::engine::general_purpose::STANDARD
                        .decode(data)
                        .unwrap_or_default(),
                    mime_type: mime_type.clone(),
                })
            }
            ContentBlock::Thinking { .. } | ContentBlock::ToolCall(_) => continue,
        };
        content.push(wire::McpToolResultContentItem {
            content: Some(item),
        });
    }
    if content.is_empty() {
        content.push(wire::McpToolResultContentItem {
            content: Some(wire::mcp_tool_result_content_item::Content::Text(
                wire::McpTextContent {
                    text: String::new(),
                },
            )),
        });
    }
    let reply = wire::mcp_result::Result::Success(wire::McpSuccess {
        content,
        is_error: result.is_error,
    });
    send(
        sender,
        wire::AgentClientMessage {
            message: Some(wire::agent_client_message::Message::ExecClientMessage(
                wire::ExecClientMessage {
                    id,
                    exec_id,
                    message: Some(wire::exec_client_message::Message::McpResult(
                        wire::McpResult {
                            result: Some(reply),
                        },
                    )),
                },
            )),
        },
    )
}

fn find_tool_result<'a>(context: &'a Context, call_id: &str) -> Option<&'a ToolResultMessage> {
    context
        .messages
        .iter()
        .rev()
        .find_map(|message| match message {
            Message::ToolResult(result) if result.tool_call_id == call_id => Some(result),
            _ => None,
        })
}

fn tool_result_text(result: &ToolResultMessage) -> String {
    result
        .content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn strip_tool_prefix(name: &str) -> &str {
    name.trim_prefix("mcp_kiss_")
}

struct BuiltRequest {
    message: wire::AgentClientMessage,
    blobs: HashMap<Vec<u8>, Vec<u8>>,
}

fn build_request(
    model: &Model,
    context: &Context,
    options: &StreamOptions,
) -> Result<BuiltRequest> {
    let mut blobs = HashMap::new();
    let (history, user_text, images) = split_context(context);
    let mut root_ids = Vec::new();
    if let Some(system) = context
        .system_prompt
        .as_deref()
        .filter(|text| !text.trim().is_empty())
    {
        root_ids.push(store_blob(
            serde_json::to_vec(&serde_json::json!({
                "role": "user",
                "content": [{"type": "text", "text": format!("<rules>\n{system}\n</rules>")}],
            }))?,
            &mut blobs,
        ));
    }
    for message in history {
        if let Some(json) = root_message(message) {
            root_ids.push(store_blob(serde_json::to_vec(&json)?, &mut blobs));
        }
    }
    let selected_context_blob = store_blob(
        wire::SelectedContextBlob {
            root_prompt_messages_json: root_ids.clone(),
            client_name: "kiss".into(),
        }
        .encode_to_vec(),
        &mut blobs,
    );
    let message_id = Uuid::new_v4().to_string();
    let selected_images = images
        .into_iter()
        .map(|(data, mime_type)| wire::SelectedImage {
            uuid: Uuid::new_v4().to_string(),
            mime_type,
            data_or_blob_id: Some(wire::selected_image::DataOrBlobId::Data(data)),
        })
        .collect();
    let user_message = wire::UserMessage {
        text: user_text,
        message_id: message_id.clone(),
        selected_context: Some(wire::SelectedContext { selected_images }),
        mode: 1,
        selected_context_blob,
        correlation_id: message_id,
    };
    let tools = context
        .tools
        .iter()
        .map(mcp_tool)
        .collect::<Result<Vec<_>>>()?;
    let run_request = wire::AgentRunRequest {
        conversation_state: Some(wire::ConversationStateStructure {
            root_prompt_messages_json: root_ids,
            mode: Some(1),
            client_name: "kiss".into(),
        }),
        action: Some(wire::ConversationAction {
            action: Some(wire::conversation_action::Action::UserMessageAction(
                wire::UserMessageAction {
                    user_message: Some(user_message),
                },
            )),
        }),
        mcp_tools: Some(wire::McpTools { mcp_tools: tools }),
        conversation_id: Some(Uuid::new_v4().to_string()),
        model_details: Some(wire::ModelDetails {
            model_id: model.id.clone(),
            display_model_id: model.id.clone(),
            display_name: model.name.clone(),
            max_mode: matches!(options.reasoning, crate::ThinkingLevel::Max).then_some(true),
            ..Default::default()
        }),
        requested_model: Some(requested_model(model, options)),
        custom_system_prompt: None,
    };
    Ok(BuiltRequest {
        message: wire::AgentClientMessage {
            message: Some(wire::agent_client_message::Message::RunRequest(Box::new(
                run_request,
            ))),
        },
        blobs,
    })
}

type SplitContext<'a> = (&'a [Message], String, Vec<(Vec<u8>, String)>);

fn split_context(context: &Context) -> SplitContext<'_> {
    if let Some((index, user)) =
        context
            .messages
            .iter()
            .enumerate()
            .rev()
            .find_map(|(index, message)| match message {
                Message::User(user) => Some((index, user)),
                _ => None,
            })
        && index + 1 == context.messages.len()
    {
        let images = match &user.content {
            crate::types::UserContent::Blocks(blocks) => blocks
                .iter()
                .filter_map(|block| match block {
                    ContentBlock::Image { data, mime_type } => {
                        base64::engine::general_purpose::STANDARD
                            .decode(data)
                            .ok()
                            .map(|data| (data, mime_type.clone()))
                    }
                    _ => None,
                })
                .collect(),
            crate::types::UserContent::Text(_) => Vec::new(),
        };
        return (&context.messages[..index], user.content.as_text(), images);
    }
    (
        &context.messages,
        "Continue from the tool results above.".into(),
        Vec::new(),
    )
}

fn root_message(message: &Message) -> Option<serde_json::Value> {
    match message {
        Message::User(user) => Some(serde_json::json!({
            "role": "user",
            "content": [{"type": "text", "text": format!("<user_query>\n{}\n</user_query>", user.content.as_text())}],
        })),
        Message::Assistant(assistant) => {
            let content = assistant
                .content
                .iter()
                .filter_map(|block| match block {
                    ContentBlock::Text { text, .. } if !text.is_empty() => {
                        Some(serde_json::json!({"type": "text", "text": text}))
                    }
                    ContentBlock::ToolCall(call) => Some(serde_json::json!({
                        "type": "tool-call",
                        "toolCallId": call.id,
                        "toolName": format!("mcp_kiss_{}", call.name),
                        "args": call.arguments,
                    })),
                    _ => None,
                })
                .collect::<Vec<_>>();
            (!content.is_empty())
                .then(|| serde_json::json!({"role": "assistant", "content": content}))
        }
        Message::ToolResult(result) => Some(serde_json::json!({
            "role": "tool",
            "content": [{
                "type": "tool-result",
                "toolCallId": result.tool_call_id,
                "toolName": format!("mcp_kiss_{}", result.tool_name),
                "result": tool_result_text(result),
                "isError": result.is_error,
            }],
        })),
    }
}

fn store_blob(data: Vec<u8>, blobs: &mut HashMap<Vec<u8>, Vec<u8>>) -> Vec<u8> {
    let id = Sha256::digest(&data).to_vec();
    blobs.insert(id.clone(), data);
    id
}

fn mcp_tool(tool: &ToolDef) -> Result<wire::McpToolDefinition> {
    Ok(wire::McpToolDefinition {
        name: tool.name.clone(),
        description: tool.description.clone(),
        input_schema: json_to_proto(&tool.parameters).encode_to_vec(),
        provider_identifier: "kiss".into(),
        tool_name: tool.name.clone(),
    })
}

fn requested_model(model: &Model, options: &StreamOptions) -> wire::RequestedModel {
    let mut parameters = Vec::new();
    if model.id == "gpt-5.5" {
        parameters.push(wire::ModelParameter {
            id: "context".into(),
            value: "272k".into(),
        });
        parameters.push(wire::ModelParameter {
            id: "reasoning".into(),
            value: match options.reasoning {
                crate::ThinkingLevel::Off => "none",
                crate::ThinkingLevel::Minimal | crate::ThinkingLevel::Low => "low",
                crate::ThinkingLevel::Medium => "medium",
                crate::ThinkingLevel::High => "high",
                crate::ThinkingLevel::Xhigh | crate::ThinkingLevel::Max => "extra-high",
            }
            .into(),
        });
        parameters.push(wire::ModelParameter {
            id: "fast".into(),
            value: options.fast_mode.to_string(),
        });
    }
    wire::RequestedModel {
        model_id: model.id.clone(),
        max_mode: matches!(options.reasoning, crate::ThinkingLevel::Max),
        parameters,
    }
}

fn json_to_proto(input: &serde_json::Value) -> Value {
    let kind = match input {
        serde_json::Value::Null => value::Kind::NullValue(0),
        serde_json::Value::Bool(value) => value::Kind::BoolValue(*value),
        serde_json::Value::Number(value) => value::Kind::NumberValue(value.as_f64().unwrap_or(0.0)),
        serde_json::Value::String(value) => value::Kind::StringValue(value.clone()),
        serde_json::Value::Array(values) => value::Kind::ListValue(ListValue {
            values: values.iter().map(json_to_proto).collect(),
        }),
        serde_json::Value::Object(fields) => value::Kind::StructValue(Struct {
            fields: fields
                .iter()
                .map(|(key, value)| (key.clone(), json_to_proto(value)))
                .collect(),
        }),
    };
    Value { kind: Some(kind) }
}

fn proto_to_json(input: Value) -> serde_json::Value {
    match input.kind {
        None | Some(value::Kind::NullValue(_)) => serde_json::Value::Null,
        Some(value::Kind::BoolValue(value)) => value.into(),
        Some(value::Kind::NumberValue(value)) => {
            // Protobuf Value stores all numbers as doubles, including integer tool inputs.
            if value.fract() == 0.0 && value.abs() <= 9_007_199_254_740_991.0 {
                (value as i64).into()
            } else {
                serde_json::json!(value)
            }
        }
        Some(value::Kind::StringValue(value)) => value.into(),
        Some(value::Kind::ListValue(value)) => {
            serde_json::Value::Array(value.values.into_iter().map(proto_to_json).collect())
        }
        Some(value::Kind::StructValue(value)) => serde_json::Value::Object(
            value
                .fields
                .into_iter()
                .map(|(key, value)| (key, proto_to_json(value)))
                .collect(),
        ),
    }
}

fn decode_arguments(args: HashMap<String, Vec<u8>>) -> Result<serde_json::Value> {
    let mut output = serde_json::Map::new();
    for (name, bytes) in args {
        let value = Value::decode(bytes.as_slice())
            .map(proto_to_json)
            .unwrap_or_else(|_| String::from_utf8_lossy(&bytes).into_owned().into());
        output.insert(name, value);
    }
    Ok(serde_json::Value::Object(output))
}

/// Fetch the account model list with Cursor's unary native RPC.
pub async fn discover_models(access_token: &str) -> Result<Vec<Model>> {
    let base_url = cursor_url(DEFAULT_URL);
    let url = format!("{base_url}{MODELS_PATH}");
    let mode = CursorTransport::from_env()?;
    let response = cursor_request(&url, access_token, false, mode)
        .body(wire::GetUsableModelsRequest::default().encode_to_vec())
        .send()
        .await
        .with_context(|| format!("request Cursor models from {url}"))?;
    let transport = if response.version() == http::Version::HTTP_2 {
        CursorTransport::Http2
    } else {
        CursorTransport::Http1
    };
    let status = response.status();
    let bytes = response.bytes().await?;
    if mode == CursorTransport::Auto {
        negotiated_transports()
            .lock()
            .unwrap()
            .insert(base_url, transport);
    }
    if !status.is_success() {
        anyhow::bail!(
            "Cursor models returned HTTP {status}: {}",
            crate::truncate_err(&String::from_utf8_lossy(&bytes))
        );
    }
    let response = wire::GetUsableModelsResponse::decode(bytes.as_ref())?;
    let mut models = Vec::new();
    for item in response.models {
        if item.model_id.trim().is_empty() {
            continue;
        }
        let name = [
            item.display_name,
            item.display_name_short,
            item.display_model_id,
        ]
        .into_iter()
        .find(|value| !value.trim().is_empty())
        .unwrap_or_else(|| item.model_id.clone());
        models.push(Model {
            id: if item.aliases.iter().any(|alias| alias == "auto") {
                "auto".into()
            } else {
                item.model_id
            },
            name,
            api: API.into(),
            provider: PROVIDER.into(),
            base_url: cursor_url(DEFAULT_URL),
            reasoning: item.thinking_details.is_some(),
            input: vec!["text".into(), "image".into()],
            cost: ModelCost::default(),
            prompt_cache: None,
            context_window: 200_000,
            max_tokens: 128_000,
            compat: None,
            thinking_level_map: BTreeMap::new(),
            headers: BTreeMap::new(),
            sampling_params: Default::default(),
            sampling_params_by_thinking_level: Default::default(),
        });
    }
    Ok(models)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{ToolCall, UserContent, UserMessage, now_ms};

    fn model() -> Model {
        Model {
            id: "auto".into(),
            name: "Auto".into(),
            api: API.into(),
            provider: PROVIDER.into(),
            base_url: DEFAULT_URL.into(),
            reasoning: true,
            input: vec!["text".into(), "image".into()],
            cost: Default::default(),
            prompt_cache: None,
            context_window: 200_000,
            max_tokens: 128_000,
            compat: None,
            thinking_level_map: Default::default(),
            headers: Default::default(),
            sampling_params: Default::default(),
            sampling_params_by_thinking_level: Default::default(),
        }
    }

    #[test]
    fn request_contains_history_current_prompt_and_tools() {
        let context = Context {
            system_prompt: Some("Be exact.".into()),
            messages: vec![
                Message::User(UserMessage {
                    content: UserContent::Text("old".into()),
                    timestamp: now_ms(),
                }),
                Message::Assistant(crate::AssistantMessage {
                    content: vec![ContentBlock::ToolCall(ToolCall {
                        id: "call-1".into(),
                        name: "read".into(),
                        arguments: serde_json::json!({"path": "x"}),
                        thought_signature: None,
                        arguments_error: None,
                    })],
                    ..crate::AssistantMessage::empty(API, PROVIDER, "auto")
                }),
                Message::User(UserMessage {
                    content: UserContent::Text("new".into()),
                    timestamp: now_ms(),
                }),
            ],
            tools: vec![ToolDef {
                name: "read".into(),
                description: "Read a file".into(),
                parameters: serde_json::json!({"type": "object", "properties": {"path": {"type": "string"}}}),
            }],
            ..Default::default()
        };
        let built = build_request(&model(), &context, &StreamOptions::default()).unwrap();
        let Some(wire::agent_client_message::Message::RunRequest(request)) = built.message.message
        else {
            panic!("run request");
        };
        assert_eq!(request.requested_model.unwrap().model_id, "auto");
        assert_eq!(request.mcp_tools.unwrap().mcp_tools[0].tool_name, "read");
        let action = request.action.unwrap().action.unwrap();
        let wire::conversation_action::Action::UserMessageAction(action) = action;
        assert_eq!(action.user_message.unwrap().text, "new");
        let state = request.conversation_state.unwrap();
        assert_eq!(state.root_prompt_messages_json.len(), 3);
        assert!(
            state
                .root_prompt_messages_json
                .iter()
                .all(|id| built.blobs.contains_key(id))
        );
    }

    #[test]
    fn protobuf_value_keeps_json_argument_types() {
        let input = serde_json::json!({"s":"x","n":2.5,"b":true,"a":[null, 1.5]});
        assert_eq!(proto_to_json(json_to_proto(&input)), input);
    }

    #[test]
    fn tool_prefix_is_removed_once() {
        assert_eq!(strip_tool_prefix("mcp_kiss_read"), "read");
        assert_eq!(strip_tool_prefix("read"), "read");
    }

    #[test]
    fn blob_request_returns_exact_stored_bytes() {
        let (sender, mut receiver) = mpsc::unbounded_channel();
        let id = vec![1, 2, 3];
        let data = b"prompt json".to_vec();
        let mut blobs = HashMap::from([(id.clone(), data.clone())]);
        handle_kv(
            wire::KvServerMessage {
                id: 7,
                message: Some(wire::kv_server_message::Message::GetBlobArgs(
                    wire::GetBlobArgs { blob_id: id },
                )),
            },
            &mut blobs,
            &sender,
        )
        .unwrap();
        let bytes = receiver.blocking_recv().unwrap();
        let message = wire::AgentClientMessage::decode(bytes.as_slice()).unwrap();
        let Some(wire::agent_client_message::Message::KvClientMessage(reply)) = message.message
        else {
            panic!("KV reply");
        };
        let Some(wire::kv_client_message::Message::GetBlobResult(reply)) = reply.message else {
            panic!("blob reply");
        };
        assert_eq!(reply.blob_data, Some(data));
    }

    #[test]
    fn tool_result_is_sent_as_mcp_result() {
        let (sender, mut receiver) = mpsc::unbounded_channel();
        let result = ToolResultMessage {
            tool_call_id: "call-1".into(),
            tool_name: "read".into(),
            content: vec![ContentBlock::text("file data")],
            details: None,
            usage: None,
            is_error: false,
            timestamp: now_ms(),
        };
        send_tool_result(&sender, 9, "exec-9".into(), &result).unwrap();
        let bytes = receiver.blocking_recv().unwrap();
        let message = wire::AgentClientMessage::decode(bytes.as_slice()).unwrap();
        let Some(wire::agent_client_message::Message::ExecClientMessage(reply)) = message.message
        else {
            panic!("exec reply");
        };
        assert_eq!(reply.id, 9);
        assert_eq!(reply.exec_id, "exec-9");
        let Some(wire::exec_client_message::Message::McpResult(result)) = reply.message else {
            panic!("MCP reply");
        };
        let Some(wire::mcp_result::Result::Success(success)) = result.result else {
            panic!("MCP success");
        };
        let Some(wire::mcp_tool_result_content_item::Content::Text(text)) =
            success.content[0].content.as_ref()
        else {
            panic!("text result");
        };
        assert_eq!(text.text, "file data");
    }

    #[test]
    fn native_file_results_follow_cursor_shapes() {
        use wire::grep_union_result::Result as Union;
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/a-1-b.rs"), "x").unwrap();
        std::fs::write(dir.path().join("lib.rs"), "x").unwrap();
        let output = |text: &str, is_error: bool| ToolResultMessage {
            tool_call_id: "call".into(),
            tool_name: "grep".into(),
            content: vec![ContentBlock::text(text)],
            details: None,
            usage: None,
            is_error,
            timestamp: 0,
        };
        // A context line whose file name holds `-1-`, a match whose text holds
        // `:2:`, and a KISS notice after the blank line.
        let text = "src/a-1-b.rs-4-before\nsrc/a-1-b.rs:5:let x = y:2:z\nlib.rs:9:fn main()\nmissing.rs:1:gone\n\n[Match limit of 2 reached. Narrow the pattern or raise limit.]";
        let union = |mode: Option<&str>| {
            let args = wire::GrepArgs {
                pattern: "x".into(),
                output_mode: mode.map(Into::into),
                ..Default::default()
            };
            let Some(wire::grep_result::Result::Success(success)) =
                grep_result(&args, &output(text, false), dir.path()).result
            else {
                panic!("grep success")
            };
            assert_eq!(success.output_mode, mode.unwrap_or("content"));
            assert_eq!(success.workspace_results.len(), 1);
            success
                .workspace_results
                .into_values()
                .next()
                .unwrap()
                .result
                .unwrap()
        };
        let Union::Content(content) = union(None) else {
            panic!("content result")
        };
        assert!(content.client_truncated);
        assert_eq!((content.total_lines, content.total_matched_lines), (3, 2));
        assert_eq!(content.matches[0].file, "src/a-1-b.rs");
        assert_eq!(
            content.matches[0].matches,
            [
                wire::GrepContentMatch {
                    line_number: 4,
                    content: "before".into(),
                    is_context_line: true
                },
                wire::GrepContentMatch {
                    line_number: 5,
                    content: "let x = y:2:z".into(),
                    is_context_line: false
                },
            ]
        );
        assert_eq!(content.matches[1].file, "lib.rs");
        assert_eq!(content.matches.len(), 2);
        let Union::Files(files) = union(Some("files_with_matches")) else {
            panic!("files result")
        };
        assert_eq!(files.files, ["src/a-1-b.rs", "lib.rs"]);
        let Union::Count(count) = union(Some("count")) else {
            panic!("count result")
        };
        assert_eq!((count.total_files, count.total_matches), (2, 2));
        // Cursor's Glob is a Grep with no pattern. `rg --files` prints paths
        // from the workspace, the find tool prints them from the search path,
        // and `rg --count` prints `path:N`.
        let listed = |path: Option<&str>, mode: &str, text: &str| {
            let args = wire::GrepArgs {
                path: path.map(Into::into),
                output_mode: Some(mode.into()),
                ..Default::default()
            };
            let Some(wire::grep_result::Result::Success(success)) =
                grep_result(&args, &output(text, false), dir.path()).result
            else {
                panic!("grep success for {text:?}")
            };
            success
                .workspace_results
                .into_values()
                .next()
                .unwrap()
                .result
                .unwrap()
        };
        let mode = "files_with_matches";
        for (path, text, expected) in [
            (
                None,
                "./lib.rs\nsrc/a-1-b.rs",
                &["lib.rs", "src/a-1-b.rs"][..],
            ),
            (
                Some("src"),
                "a-1-b.rs\n\n[Result limit of 1 reached.]",
                &["src/a-1-b.rs"][..],
            ),
            (None, "No files found", &[][..]),
        ] {
            let Union::Files(files) = listed(path, mode, text) else {
                panic!("files result")
            };
            assert_eq!(files.files, expected, "{text:?}");
        }
        let Union::Count(count) = listed(None, "count", "src/a-1-b.rs:3\nlib.rs:1") else {
            panic!("count result")
        };
        assert_eq!((count.total_files, count.total_matches), (2, 4));
        assert!(matches!(
            grep_result(&wire::GrepArgs::default(), &output("Invalid pattern: x", true), dir.path()).result,
            Some(wire::grep_result::Result::Error(error)) if error.error == "Invalid pattern: x"
        ));

        let Some(wire::ls_result::Result::Success(ls)) = ls_result(
            "src",
            &output("nested/\nfile.rs\n\n[1 entries limit reached]", false),
            dir.path(),
        )
        .result
        else {
            panic!("ls success")
        };
        let root = ls.directory_tree_root.unwrap();
        assert_eq!(root.abs_path, dir.path().join("src").to_string_lossy());
        assert_eq!(
            root.children_dirs[0].abs_path,
            dir.path().join("src").join("nested").to_string_lossy()
        );
        assert_eq!(
            root.children_files,
            [wire::LsFile {
                name: "file.rs".into()
            }]
        );
        assert_eq!(root.num_files, 1);
        assert!(matches!(
            ls_result("gone", &output("Path not found: gone", true), dir.path()).result,
            Some(wire::ls_result::Result::Error(error)) if error.path == "gone"
        ));

        std::fs::write(dir.path().join("three.rs"), "a\nb\nc\n").unwrap();
        let read = |text: &str, max_chars, is_error| {
            read_result(
                "three.rs".into(),
                max_chars,
                true,
                &output(text, is_error),
                dir.path(),
            )
            .result
        };
        // The KISS paging notice is removed and reported as `truncated`.
        let Some(wire::read_result::Result::Success(paged)) = read(
            "a\nb\n\n[Showing lines 1-2. Use offset=3 to continue.]",
            None,
            false,
        ) else {
            panic!("read success")
        };
        assert_eq!(
            paged.output,
            Some(wire::read_success::Output::Content("a\nb".into()))
        );
        assert_eq!(
            (
                paged.total_lines,
                paged.file_size,
                paged.truncated,
                paged.range_applied
            ),
            (3, 6, true, true)
        );
        let Some(wire::read_result::Result::Success(cut)) = read("abcdefgh", Some(4), false) else {
            panic!("read success")
        };
        assert_eq!(
            cut.output,
            Some(wire::read_success::Output::Content("abcd".into()))
        );
        assert!(cut.truncated);
        assert!(matches!(
            read("File not found", None, true),
            Some(wire::read_result::Result::Error(error)) if error.path == "three.rs" && error.error == "File not found"
        ));
        // A missing rg or a bad pattern prints text with no match lines: an error, not zero matches.
        assert!(matches!(
            grep_result(&wire::GrepArgs::default(), &output("zsh: command not found: rg", false), dir.path()).result,
            Some(wire::grep_result::Result::Error(error)) if error.error.contains("not found: rg")
        ));
        assert!(matches!(
            grep_result(
                &wire::GrepArgs::default(),
                &output("(no output)", false),
                dir.path()
            )
            .result,
            Some(wire::grep_result::Result::Success(_))
        ));
    }

    #[tokio::test]
    async fn response_id_resumes_a_parked_tool_stream_without_a_new_request() {
        let response_id = format!("cursor:test-{}", Uuid::new_v4());
        let (sender, receiver) = oneshot::channel();
        pending()
            .lock()
            .unwrap()
            .insert(response_id.clone(), sender);
        let result = ToolResultMessage {
            tool_call_id: "call-1".into(),
            tool_name: "read".into(),
            content: vec![ContentBlock::text("file data")],
            details: None,
            usage: None,
            is_error: false,
            timestamp: now_ms(),
        };
        let context = Context {
            messages: vec![
                Message::Assistant(crate::AssistantMessage {
                    response_id: Some(response_id.clone()),
                    ..crate::AssistantMessage::empty(API, PROVIDER, "auto")
                }),
                Message::ToolResult(result),
            ],
            ..Default::default()
        };
        let (sink, output) = crate::EventStream::channel();
        super::stream(&model(), &context, &StreamOptions::default(), sink).await;
        let resumed = receiver.await.unwrap();
        assert!(find_tool_result(&resumed.context, "call-1").is_some());
        let mut builder = new_builder(&model(), resumed.sink, &response_id);
        let index = builder.begin_text();
        builder.append_text(index, "continued");
        builder.end_text(index);
        builder.finish(StopReason::Stop, &model());
        assert_eq!(output.result().await.text(), "continued");
    }

    #[tokio::test]
    async fn a_new_prompt_ends_a_parked_tool_stream_instead_of_resuming_it() {
        let session_id = format!("session-{}", Uuid::new_v4());
        let (sender, receiver) = oneshot::channel();
        pending().lock().unwrap().insert(session_id.clone(), sender);
        let context = Context {
            messages: vec![Message::User(crate::UserMessage {
                content: crate::UserContent::Text("a new prompt".into()),
                timestamp: now_ms(),
            })],
            ..Default::default()
        };
        let options = StreamOptions {
            session_id: Some(session_id.clone()),
            ..Default::default()
        };
        let (sink, output) = crate::EventStream::channel();
        super::stream(&model(), &context, &options, sink).await;
        assert!(receiver.await.is_err(), "the parked run must not resume");
        assert!(!pending().lock().unwrap().contains_key(&session_id));
        assert!(output.result().await.error_message.is_some());
    }

    // These fixture types use the upstream field numbers independently of the
    // production transport structs, so a wire-format regression fails here.
    #[derive(Clone, PartialEq, prost::Message)]
    struct FixtureRequestId {
        #[prost(string, tag = "1")]
        request_id: String,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    struct FixtureAppend {
        #[prost(message, optional, tag = "2")]
        request_id: Option<FixtureRequestId>,
        #[prost(int64, tag = "3")]
        seqno: i64,
        #[prost(bytes = "vec", tag = "4")]
        data: Vec<u8>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    struct FixtureDefaultModel {
        #[prost(message, optional, tag = "1")]
        model: Option<FixtureModel>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    struct FixtureModel {
        #[prost(string, tag = "1")]
        id: String,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    struct FixtureInitialRun {
        #[prost(message, optional, tag = "1")]
        run: Option<FixtureModelSelection>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    struct FixtureModelSelection {
        #[prost(message, optional, tag = "3")]
        details: Option<FixtureModel>,
        #[prost(message, optional, tag = "9")]
        requested: Option<FixtureModel>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    struct FixtureSetupReply {
        #[prost(message, optional, tag = "2")]
        exec: Option<FixtureSetupExec>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    struct FixtureSetupExec {
        #[prost(uint32, tag = "1")]
        id: u32,
        #[prost(string, tag = "15")]
        exec_id: String,
        #[prost(message, optional, tag = "10")]
        result: Option<FixtureSetupResult>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    struct FixtureSetupResult {
        #[prost(message, optional, tag = "1")]
        success: Option<FixtureSetupSuccess>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    struct FixtureSetupSuccess {
        #[prost(message, optional, tag = "1")]
        context: Option<FixtureSetupContext>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    struct FixtureSetupContext {
        #[prost(message, repeated, tag = "2")]
        rules: Vec<FixtureRule>,
        #[prost(message, optional, tag = "4")]
        env: Option<FixtureEnv>,
        #[prost(message, repeated, tag = "7")]
        tools: Vec<wire::McpToolDefinition>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    struct FixtureEnv {
        #[prost(string, repeated, tag = "2")]
        workspace_paths: Vec<String>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    struct FixtureRule {
        #[prost(string, tag = "2")]
        content: String,
        #[prost(message, optional, tag = "3")]
        rule_type: Option<FixtureGlobalRule>,
        #[prost(int32, tag = "4")]
        source: i32,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    struct FixtureGlobalRule {
        #[prost(bytes = "vec", optional, tag = "1")]
        global: Option<Vec<u8>>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    struct FixtureShellReply {
        #[prost(message, optional, tag = "2")]
        exec: Option<FixtureShellExec>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    struct FixtureShellExec {
        #[prost(uint32, tag = "1")]
        id: u32,
        #[prost(string, tag = "15")]
        exec_id: String,
        #[prost(message, optional, tag = "2")]
        result: Option<FixtureShellResult>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    struct FixtureShellResult {
        #[prost(message, optional, tag = "1")]
        success: Option<FixtureShellOutcome>,
        #[prost(message, optional, tag = "2")]
        failure: Option<FixtureShellOutcome>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    struct FixtureShellOutcome {
        #[prost(string, tag = "1")]
        command: String,
        #[prost(string, tag = "2")]
        cwd: String,
        #[prost(int32, tag = "3")]
        code: i32,
        #[prost(string, tag = "5")]
        stdout: String,
        #[prost(string, tag = "6")]
        stderr: String,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    struct FixtureReadReply {
        #[prost(message, optional, tag = "2")]
        exec: Option<FixtureReadExec>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    struct FixtureReadExec {
        #[prost(uint32, tag = "1")]
        id: u32,
        #[prost(string, tag = "15")]
        exec_id: String,
        #[prost(message, optional, tag = "7")]
        result: Option<FixtureReadResult>,
        #[prost(message, optional, tag = "36")]
        mcp_state: Option<FixtureMcpState>,
        #[prost(message, optional, tag = "3")]
        write: Option<FixtureWriteResult>,
        #[prost(message, optional, tag = "5")]
        grep: Option<FixtureGrepResult>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    struct FixtureGrepResult {
        #[prost(message, optional, tag = "1")]
        success: Option<FixtureGrepSuccess>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    struct FixtureGrepSuccess {
        #[prost(string, tag = "3")]
        output_mode: String,
        #[prost(map = "string, message", tag = "4")]
        workspace_results: HashMap<String, FixtureGrepUnion>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    struct FixtureGrepUnion {
        #[prost(message, optional, tag = "2")]
        files: Option<FixtureGrepFiles>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    struct FixtureGrepFiles {
        #[prost(string, repeated, tag = "1")]
        files: Vec<String>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    struct FixtureWriteResult {
        #[prost(message, optional, tag = "1")]
        success: Option<FixtureWriteSuccess>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    struct FixtureWriteSuccess {
        #[prost(string, tag = "1")]
        path: String,
        #[prost(int32, tag = "2")]
        lines: i32,
        #[prost(int32, tag = "3")]
        size: i32,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    struct FixtureReadResult {
        #[prost(message, optional, tag = "1")]
        success: Option<FixtureReadSuccess>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    struct FixtureReadSuccess {
        #[prost(string, tag = "1")]
        path: String,
        #[prost(string, tag = "2")]
        content: String,
        #[prost(bool, tag = "8")]
        range_applied: bool,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    struct FixtureMcpState {
        #[prost(message, optional, tag = "1")]
        success: Option<FixtureMcpServers>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    struct FixtureMcpServers {
        #[prost(message, repeated, tag = "1")]
        servers: Vec<FixtureMcpServer>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    struct FixtureMcpServer {
        #[prost(string, tag = "2")]
        identifier: String,
        #[prost(message, repeated, tag = "5")]
        tools: Vec<wire::McpToolDefinition>,
    }

    #[tokio::test]
    async fn http1_runs_preserve_tools_append_errors_and_cancellation() {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        use tokio::net::TcpListener;
        use tokio_util::task::AbortOnDropHandle;

        for mode in [
            "context-only",
            "tools",
            "tool-heartbeats",
            "shell",
            "shell-stream",
            "shell-error",
            "shell-disabled",
            "read-native",
            "write-native",
            "mcp-state",
            "glob-native",
            "append-error",
            "cancel",
            "missing-default",
            "interaction-web-search",
            "interaction-exa-search",
            "interaction-exa-fetch",
            "interaction-web-fetch",
            "interaction-web-fetch-id",
            "interaction-question",
            "interaction-mode",
            "interaction-plan",
            "interaction-vm",
            "interaction-unknown",
        ] {
            let shell_mode = mode.starts_with("shell");
            let native_mode = matches!(
                mode,
                "read-native" | "write-native" | "mcp-state" | "glob-native"
            );
            let tool = if shell_mode && mode != "shell-disabled" {
                "bash"
            } else if mode == "write-native" {
                "write"
            } else if mode == "glob-native" {
                "find"
            } else {
                "read"
            };
            let interaction_field = match mode {
                "interaction-web-search" => Some(2u8),
                "interaction-question" => Some(3),
                "interaction-mode" => Some(4),
                "interaction-exa-search" => Some(5),
                "interaction-exa-fetch" => Some(6),
                "interaction-plan" => Some(7),
                "interaction-vm" => Some(8),
                "interaction-web-fetch" | "interaction-web-fetch-id" => Some(9),
                "interaction-unknown" => Some(10),
                _ => None,
            };
            tokio::time::timeout(Duration::from_secs(12), async {
                let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
                let mut model = model();
                if mode == "context-only" { model.id = "cursor-grok-4.5-high".into(); }
                model.base_url = format!("http://{}", listener.local_addr().unwrap());
                let (requests_tx, mut requests_rx) = mpsc::unbounded_channel();
                let _listener = AbortOnDropHandle::new(tokio::spawn(async move {
                    loop {
                        let (mut socket, _) = listener.accept().await.unwrap();
                        let requests_tx = requests_tx.clone();
                        tokio::spawn(async move {
                            let mut bytes = Vec::new();
                            while !bytes.ends_with(b"\r\n\r\n") {
                                bytes.push(socket.read_u8().await.unwrap());
                                assert!(bytes.len() < 8192);
                            }
                            let headers = String::from_utf8(bytes).unwrap().to_ascii_lowercase();
                            assert!(headers.lines().next().unwrap().ends_with("http/1.1"), "{headers}");
                            let length: usize = headers.lines().find_map(|line| line.strip_prefix("content-length: ")).unwrap_or("0").parse().unwrap();
                            let mut body = vec![0; length];
                            socket.read_exact(&mut body).await.unwrap();
                            requests_tx.send((socket, headers, body)).unwrap();
                        });
                    }
                }));
                let (initial_tx, initial_rx) = oneshot::channel();
                let (alive_tx, alive_rx) = oneshot::channel();
                let mut server = AbortOnDropHandle::new(tokio::spawn(async move {
                    let mut run_socket = None;
                    let mut run_id = None;
                    let mut append_id = None;
                    let mut seqno = 0;
                    let mut initial_seen = false;
                    let mut tool_sent = false;
                    let mut tool_sent_at = None::<tokio::time::Instant>;
                    let mut shell_events = Vec::new();
                    let mut exec_result_seen = false;
                    let mut context_closed = false;
                    let mut initial_tx = Some(initial_tx);
                    let mut alive_tx = Some(alive_tx);
                    let mut connection_alive = false;
                    let mut exec_alive = false;
                    while let Some((mut socket, headers, body)) = requests_rx.recv().await {
                        assert!(headers.contains("authorization: bearer test-key"));
                        if headers.starts_with("post /agent.v1.agentservice/getusablemodels ") {
                            assert!(body.is_empty());
                            socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.unwrap();
                            continue;
                        }
                        if headers.starts_with("post /agent.v1.agentservice/getdefaultmodelforcli ") {
                            assert!(body.is_empty());
                            let body = FixtureDefaultModel { model: if mode == "missing-default" { None } else { Some(FixtureModel { id: "cursor-grok-4.5-high".into() }) } }.encode_to_vec();
                            socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).as_bytes()).await.unwrap();
                            socket.write_all(&body).await.unwrap();
                            continue;
                        }
                        assert!(mode != "missing-default", "do not submit input without a valid account default");
                        assert!(headers.contains("x-cursor-streaming: true"));
                        if headers.starts_with("post /agent.v1.agentservice/runsse ") {
                            assert!(run_socket.is_none(), "tool continuation opened another run");
                            assert_eq!(body[0], 0);
                            assert_eq!(u32::from_be_bytes(body[1..5].try_into().unwrap()) as usize, body.len() - 5);
                            run_id = Some(FixtureRequestId::decode(&body[5..]).unwrap());
                            socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/connect+proto\r\nTransfer-Encoding: chunked\r\n\r\n").await.unwrap();
                            run_socket = Some(socket);
                        } else {
                            assert!(headers.starts_with("post /aiserver.v1.bidiservice/bidiappend "));
                            assert!(headers.contains("content-type: application/proto\r\n"));
                            let append = FixtureAppend::decode(body.as_slice()).unwrap();
                            assert_eq!(append.seqno, seqno);
                            seqno += 1;
                            if let Some(previous) = append_id.as_ref() {
                                assert_eq!(append.request_id.as_ref(), Some(previous));
                            }
                            append_id = append.request_id;
                            if let Some(reply) = FixtureSetupReply::decode(append.data.as_slice()).unwrap().exec
                                && let Some(result) = reply.result
                            {
                                assert_eq!(reply.id, 8);
                                assert_eq!(reply.exec_id, "context-8");
                                let context = result.success.unwrap().context.unwrap();
                                assert_eq!(context.tools[0].tool_name, tool);
                                assert_eq!(context.rules[0].content, "Follow KISS instructions");
                                // Cursor reports the workspace as `none` when this is empty.
                                assert_eq!(context.env.unwrap().workspace_paths, [std::env::current_dir().unwrap().to_string_lossy()]);
                                assert_eq!(context.rules[0].source, 2);
                                assert_eq!(context.rules[0].rule_type.as_ref().unwrap().global, Some(Vec::new()));
                                socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.unwrap();
                                let frame = if mode == "write-native" {
                                    // Independent upstream WriteArgs tag 3: path 1, fileText 2, toolCallId 3.
                                    wire::frame_bytes(b"\x12\x25\x08\x09\x7a\x06exec-9\x1a\x19\x0a\x07out.txt\x12\x06hello\n\x1a\x06call-1")
                                } else if mode == "read-native" {
                                    // Independent upstream ReadArgs tag 7: path 1, toolCallId 2, offset 4, limit 5.
                                    wire::frame_bytes(b"\x12\x21\x08\x09\x7a\x06exec-9\x3a\x15\x0a\x07file.rs\x12\x06call-1\x20\x02\x28\x03")
                                } else if mode == "glob-native" {
                                    // Independent upstream GrepArgs tag 5 as Cursor's Glob sends it:
                                    // no pattern, glob 3, outputMode 4, toolCallId 14.
                                    wire::frame_bytes(b"\x12\x2e\x08\x09\x7a\x06exec-9\x2a\x22\x1a\x04*.rs\x22\x12files_with_matches\x72\x06call-1")
                                } else if mode == "mcp-state" {
                                    // Independent upstream McpStateExecArgs tag 36: serverIdentifiers 1.
                                    wire::frame_bytes(b"\x12\x13\x08\x09\x7a\x06exec-9\xa2\x02\x06\x0a\x04kiss")
                                } else if shell_mode {
                                    // Independent upstream ShellArgs tag 2 / ShellStreamArgs tag 14.
                                    let payload = if mode == "shell-stream" {
                                        b"\x12\x28\x08\x09\x7a\x06exec-9\x72\x1c\x0a\x04date\x12\x09workspace\x18\xdc\x0b\x22\x06call-1".as_slice()
                                    } else {
                                        b"\x12\x28\x08\x09\x7a\x06exec-9\x12\x1c\x0a\x04date\x12\x09workspace\x18\xdc\x0b\x22\x06call-1".as_slice()
                                    };
                                    wire::frame_bytes(payload)
                                } else { wire::frame(&wire::AgentServerMessage {
                                    message: Some(wire::agent_server_message::Message::ExecServerMessage(wire::ExecServerMessage {
                                        id: 9, exec_id: "exec-9".into(), message: Some(wire::exec_server_message::Message::McpArgs(wire::McpArgs {
                                            name: "read".into(), tool_call_id: "call-1".into(), args: HashMap::from([
                                                ("timeout_ms".into(), b"\x11\x00\x00\x00\x00\x00\x4c\xed\x40".to_vec()),
                                                ("fraction".into(), b"\x11\x00\x00\x00\x00\x00\x00\xf8\x3f".to_vec()),
                                                ("offset".into(), b"\x11\x00\x00\x00\x00\x00\x00\x00\xc0".to_vec()),
                                            ]), ..Default::default()
                                        })),
                                    })),
                                }) };
                                let run = run_socket.as_mut().unwrap();
                                run.write_all(format!("{:x}\r\n", frame.len()).as_bytes()).await.unwrap();
                                run.write_all(&frame).await.unwrap();
                                run.write_all(b"\r\n").await.unwrap();
                                continue;
                            }
                            // Independent upstream tags: client control=5, heartbeat=3, id=1.
                            let exec_heartbeat = append.data == [0x2a, 0x04, 0x1a, 0x02, 0x08, 9];
                            if exec_heartbeat {
                                exec_alive |= tool_sent_at.is_some_and(|at| at.elapsed() >= Duration::from_secs(2));
                                socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.unwrap();
                                if connection_alive && let Some(alive) = alive_tx.take() { alive.send(()).unwrap(); }
                                continue;
                            }
                            let message = wire::AgentClientMessage::decode(append.data.as_slice()).unwrap();
                            let status = if mode == "append-error" { "400 Bad Request" } else { "200 OK" };
                            socket.write_all(format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
                            let mut finished = false;
                            match message.message.unwrap() {
                                wire::agent_client_message::Message::RunRequest(run) => {
                                    let selection = FixtureInitialRun::decode(append.data.as_slice()).unwrap().run.unwrap();
                                    assert_eq!(selection.details.unwrap().id, "cursor-grok-4.5-high");
                                    assert_eq!(selection.requested.unwrap().id, "cursor-grok-4.5-high");
                                    assert_eq!(seqno, 1);
                                    assert_eq!(run.requested_model.unwrap().model_id, "cursor-grok-4.5-high");
                                    initial_seen = true;
                                }
                                wire::agent_client_message::Message::ClientHeartbeat(_) => {
                                    if tool_sent_at.is_some_and(|at| at.elapsed() >= Duration::from_secs(4)) {
                                        connection_alive = true;
                                        if exec_alive && let Some(alive) = alive_tx.take() { alive.send(()).unwrap(); }
                                    }
                                }
                                wire::agent_client_message::Message::InteractionResponse(_) => {
                                    // Check upstream wire tags independently of KISS's response schema.
                                    // Request id 0 is omitted by protobuf, but still requires a reply.
                                    let field = interaction_field.unwrap();
                                    let tags = match field {
                                        3 => vec![6, 3, 1, 3, 1], // question -> result -> rejected -> reason
                                        4 => vec![6, 4, 2, 1], // mode -> rejected -> reason
                                        7 => vec![6, 7, 1, 2, 1], // plan -> result -> error -> message
                                        _ => vec![6, u32::from(field), 1], // hosted operation -> approved
                                    };
                                    let mut payload = append.data.as_slice();
                                    for tag in tags {
                                        assert_eq!(prost::encoding::decode_key(&mut payload).unwrap(), (tag, prost::encoding::WireType::LengthDelimited));
                                        let length = prost::encoding::decode_varint(&mut payload).unwrap() as usize;
                                        assert_eq!(payload.len(), length);
                                        if tag == 6 && mode == "interaction-web-fetch-id" {
                                            assert_eq!(prost::encoding::decode_key(&mut payload).unwrap(), (1, prost::encoding::WireType::Varint));
                                            assert_eq!(prost::encoding::decode_varint(&mut payload).unwrap(), 42);
                                        }
                                    }
                                    if matches!(field, 3 | 4 | 7) {
                                        let reason = std::str::from_utf8(payload).unwrap();
                                        assert!(reason.contains("KISS cannot perform"));
                                        assert!(reason.contains("mcp_kiss tools"));
                                    } else {
                                        assert!(payload.is_empty());
                                    }
                                    finished = true;
                                }
                                wire::agent_client_message::Message::ExecClientMessage(reply) => {
                                    assert_eq!(reply.id, 9);
                                    assert!(context_closed);
                                    assert_eq!(reply.exec_id, "exec-9");
                                    match reply.message.unwrap() {
                                        wire::exec_client_message::Message::ShellStream(stream) => {
                                            shell_events.push(stream.event.unwrap());
                                            continue;
                                        }
                                        wire::exec_client_message::Message::ShellResult(_) => {
                                            let reply = FixtureShellReply::decode(append.data.as_slice()).unwrap().exec.unwrap();
                                            assert_eq!(reply.id, 9);
                                            assert_eq!(reply.exec_id, "exec-9");
                                            let result = reply.result.unwrap();
                                            let outcome = if mode == "shell-error" {
                                                assert!(result.success.is_none());
                                                result.failure.unwrap()
                                            } else {
                                                assert!(result.failure.is_none());
                                                result.success.unwrap()
                                            };
                                            assert_eq!(outcome.command, "date");
                                            assert_eq!(outcome.cwd, "workspace");
                                            assert_eq!(outcome.code, i32::from(mode == "shell-error"));
                                            assert_eq!(outcome.stdout, if mode == "shell-error" { "" } else { "file data" });
                                            assert_eq!(outcome.stderr, if mode == "shell-error" { "file data" } else { "" });
                                            exec_result_seen = true;
                                            continue;
                                        }
                                        wire::exec_client_message::Message::WriteResult(_) => {
                                            let reply = FixtureReadReply::decode(append.data.as_slice()).unwrap().exec.unwrap();
                                            assert_eq!((reply.id, reply.exec_id.as_str()), (9, "exec-9"));
                                            let success = reply.write.unwrap().success.unwrap();
                                            assert_eq!((success.path.as_str(), success.lines, success.size), ("out.txt", 1, 6));
                                            exec_result_seen = true;
                                            continue;
                                        }
                                        wire::exec_client_message::Message::ReadResult(_) => {
                                            let reply = FixtureReadReply::decode(append.data.as_slice()).unwrap().exec.unwrap();
                                            assert_eq!((reply.id, reply.exec_id.as_str()), (9, "exec-9"));
                                            let success = reply.result.unwrap().success.unwrap();
                                            assert_eq!((success.path.as_str(), success.content.as_str(), success.range_applied), ("file.rs", "file data", true));
                                            exec_result_seen = true;
                                            continue;
                                        }
                                        wire::exec_client_message::Message::GrepResult(_) => {
                                            let reply = FixtureReadReply::decode(append.data.as_slice()).unwrap().exec.unwrap();
                                            assert_eq!((reply.id, reply.exec_id.as_str()), (9, "exec-9"));
                                            let success = reply.grep.unwrap().success.unwrap();
                                            assert_eq!(success.output_mode, "files_with_matches");
                                            let files = success.workspace_results.into_values().next().unwrap().files.unwrap().files;
                                            assert_eq!(files, ["src/lib.rs"]);
                                            exec_result_seen = true;
                                            continue;
                                        }
                                        wire::exec_client_message::Message::McpStateResult(_) => {
                                            let reply = FixtureReadReply::decode(append.data.as_slice()).unwrap().exec.unwrap();
                                            let servers = reply.mcp_state.unwrap().success.unwrap().servers;
                                            assert_eq!(servers[0].identifier, "kiss");
                                            assert_eq!(servers[0].tools[0].tool_name, "read");
                                            exec_result_seen = true;
                                            continue;
                                        }
                                        wire::exec_client_message::Message::McpResult(result) => {
                                            let Some(wire::mcp_result::Result::Success(success)) = result.result else { panic!("MCP success") };
                                            assert_eq!(success.content[0].content, Some(wire::mcp_tool_result_content_item::Content::Text(wire::McpTextContent { text: "file data".into() })));
                                            exec_result_seen = true;
                                            continue;
                                        }
                                        _ => panic!("unexpected exec result"),
                                    }
                                }
                                wire::agent_client_message::Message::ExecClientControlMessage(control) => {
                                    match control.message.unwrap() {
                                        wire::exec_client_control_message::Message::Heartbeat(_) => panic!("unexpected exec heartbeat encoding"),
                                        wire::exec_client_control_message::Message::StreamClose(close) => {
                                            if close.id == 8 { context_closed = true; continue; }
                                            assert_eq!(close.id, 9);
                                            assert!(exec_result_seen);
                                            if mode == "shell-stream" {
                                                assert!(matches!(shell_events.as_slice(), [wire::shell_stream::Event::Start(_), wire::shell_stream::Event::Stdout(_), wire::shell_stream::Event::Exit(_)]));
                                            }
                                            finished = true;
                                        }
                                        wire::exec_client_control_message::Message::Throw(error) => {
                                            assert_eq!(mode, "shell-disabled");
                                            assert!(error.error.contains("bash"));
                                            let body = b"{\"error\":{\"message\":\"disabled bash\"}}";
                                            let mut frame = vec![wire::END_STREAM_FLAG];
                                            frame.extend_from_slice(&(body.len() as u32).to_be_bytes());
                                            frame.extend_from_slice(body);
                                            let run = run_socket.as_mut().unwrap();
                                            run.write_all(format!("{:x}\r\n", frame.len()).as_bytes()).await.unwrap();
                                            run.write_all(&frame).await.unwrap();
                                            run.write_all(b"\r\n0\r\n\r\n").await.unwrap();
                                            return;
                                        }
                                    }
                                }
                                _ => panic!("unexpected client message"),
                            }
                            if finished {
                                    let response = wire::frame(&wire::AgentServerMessage {
                                        message: Some(wire::agent_server_message::Message::InteractionUpdate(wire::InteractionUpdate {
                                            message: Some(wire::interaction_update::Message::TextDelta(wire::TextDeltaUpdate { text: "http1 ok".into() })),
                                        })),
                                    });
                                    let ended = wire::frame(&wire::AgentServerMessage {
                                        message: Some(wire::agent_server_message::Message::InteractionUpdate(wire::InteractionUpdate {
                                            message: Some(wire::interaction_update::Message::TurnEnded(wire::TurnEndedUpdate {})),
                                        })),
                                    });
                                    let body = [response, ended].concat();
                                    let run = run_socket.as_mut().unwrap();
                                    run.write_all(format!("{:x}\r\n", body.len()).as_bytes()).await.unwrap();
                                    run.write_all(&body).await.unwrap();
                                    run.write_all(b"\r\n0\r\n\r\n").await.unwrap();
                                    return;
                            }
                        }
                        if initial_seen && !tool_sent && let Some(run) = run_socket.as_mut() {
                            assert_eq!(run_id, append_id);
                            if let Some(field) = interaction_field {
                                // AgentServerMessage.interaction_query = 7, query id = 0.
                                let payload = if mode == "interaction-web-fetch-id" {
                                    vec![0x3a, 0x04, 0x08, 42, field << 3 | 2, 0x00]
                                } else {
                                    vec![0x3a, 0x02, field << 3 | 2, 0x00]
                                };
                                let frame = wire::frame_bytes(&payload);
                                run.write_all(format!("{:x}\r\n", frame.len()).as_bytes()).await.unwrap();
                                run.write_all(&frame).await.unwrap();
                                run.write_all(b"\r\n").await.unwrap();
                            }
                            if mode == "tools" || mode == "tool-heartbeats" || mode == "context-only" || shell_mode || native_mode {
                                // Upstream ExecServerMessage tag 10 is a context request,
                                // not a model-requested native tool. id=8, execId=context-8.
                                let payload = b"\x12\x0f\x08\x08\x7a\x09context-8\x52\x00";
                                let frame = wire::frame_bytes(payload);
                                run.write_all(format!("{:x}\r\n", frame.len()).as_bytes()).await.unwrap();
                                run.write_all(&frame).await.unwrap();
                                run.write_all(b"\r\n").await.unwrap();
                            }
                            initial_tx.take().unwrap().send(()).unwrap();
                            tool_sent = true;
                            tool_sent_at = Some(tokio::time::Instant::now());
                        }
                    }
                }));
                let options = StreamOptions {
                    credential: Some(crate::ResolvedCredential::api_key("test-key")),
                    ..Default::default()
                };
                let mut context = Context {
                    system_prompt: Some("Follow KISS instructions".into()),
                    messages: vec![Message::User(UserMessage { content: UserContent::Text("hi".into()), timestamp: 0 })],
                    tools: vec![ToolDef { name: tool.into(), description: "Test tool".into(), parameters: serde_json::json!({"type":"object","properties":{}}) }],
                    ..Default::default()
                };
                let output = crate::stream_simple(&model, &context, &options);
                if mode == "cancel" {
                    initial_rx.await.unwrap();
                    options.cancel.cancel();
                }
                let result = output.result().await;
                if mode == "tools" || mode == "tool-heartbeats" || mode == "context-only" || mode == "read-native" || mode == "write-native" || mode == "glob-native" || (shell_mode && mode != "shell-disabled") {
                    assert_eq!(result.stop_reason, StopReason::ToolUse);
                    if mode == "write-native" {
                        let call = result.tool_calls().next().unwrap();
                        assert_eq!((call.name.as_str(), call.id.as_str()), ("write", "call-1"));
                        assert_eq!(call.arguments, serde_json::json!({"path":"out.txt", "content":"hello\n"}));
                    } else if mode == "glob-native" {
                        let call = result.tool_calls().next().unwrap();
                        assert_eq!((call.name.as_str(), call.id.as_str()), ("find", "call-1"));
                        assert_eq!(call.arguments, serde_json::json!({"pattern":"*.rs"}));
                    } else if mode == "read-native" {
                        let call = result.tool_calls().next().unwrap();
                        assert_eq!((call.name.as_str(), call.id.as_str()), ("read", "call-1"));
                        assert_eq!(call.arguments, serde_json::json!({"path":"file.rs", "offset":2, "limit":3}));
                    } else if shell_mode {
                        let call = result.tool_calls().next().unwrap();
                        assert_eq!(call.name, "bash");
                        assert_eq!(call.arguments, serde_json::json!({"command":"date", "cwd":"workspace", "timeout":1.5}));
                    } else {
                        let call = result.tool_calls().next().unwrap();
                        assert_eq!(serde_json::from_value::<u64>(call.arguments["timeout_ms"].clone()).unwrap(), 60000);
                        assert_eq!(call.arguments["fraction"].as_f64(), Some(1.5));
                        assert_eq!(call.arguments["offset"].as_i64(), Some(-2));
                    }
                    if mode == "tool-heartbeats" {
                        tokio::time::timeout(Duration::from_secs(7), alive_rx).await
                            .expect("Cursor must receive connection and exec heartbeats while a tool is pending")
                            .unwrap();
                    }
                    context.messages.push(Message::Assistant(result));
                    context.messages.push(Message::ToolResult(ToolResultMessage {
                        tool_call_id: "call-1".into(), tool_name: tool.into(), content: vec![ContentBlock::text(if mode == "glob-native" { "src/lib.rs" } else { "file data" })], details: None, usage: None, is_error: mode == "shell-error", timestamp: 0,
                    }));
                    let continued = crate::stream_simple(&model, &context, &options).result().await;
                    assert_eq!(continued.stop_reason, StopReason::Stop);
                    assert_eq!(continued.text(), "http1 ok");
                    (&mut server).await.unwrap();
                } else if mode == "shell-disabled" {
                    assert_eq!(result.stop_reason, StopReason::Error);
                    assert!(result.tool_calls().next().is_none());
                    (&mut server).await.unwrap();
                } else if mode == "append-error" {
                    assert_eq!(result.stop_reason, StopReason::Error);
                    assert!(result.error_message.unwrap().contains("BidiAppend"));
                } else if mode == "missing-default" {
                    assert_eq!(result.stop_reason, StopReason::Error);
                    assert!(result.error_message.unwrap().contains("default model"));
                } else if mode == "interaction-vm" || mode == "interaction-unknown" {
                    assert_eq!(result.stop_reason, StopReason::Error);
                    let error = result.error_message.unwrap();
                    assert!(error.contains(if mode == "interaction-vm" { "VM setup" } else { "unknown interaction type" }));
                    assert!(error.contains("mcp_kiss tools"));
                } else if interaction_field.is_some() || mode == "mcp-state" {
                    assert_eq!(result.stop_reason, StopReason::Stop, "{result:?}");
                    assert_eq!(result.text(), "http1 ok");
                    (&mut server).await.unwrap();
                } else {
                    assert_eq!(result.stop_reason, StopReason::Aborted);
                }
            }).await.unwrap_or_else(|_| panic!("HTTP/1 fixture timed out: {mode}"));
        }
    }

    #[tokio::test]
    async fn discovery_accepts_http1() {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let url = format!("http://{}{}", listener.local_addr().unwrap(), MODELS_PATH);
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut headers = Vec::new();
            while !headers.ends_with(b"\r\n\r\n") {
                headers.push(socket.read_u8().await.unwrap());
                assert!(headers.len() < 4096);
            }
            assert!(
                headers.starts_with(b"POST /agent.v1.AgentService/GetUsableModels HTTP/1.1\r\n")
            );
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
                .await
                .unwrap();
        });
        let response = cursor_request(&url, "secret", false, CursorTransport::Auto)
            .body(Vec::new())
            .timeout(Duration::from_secs(5))
            .send()
            .await
            .unwrap();
        assert_eq!(response.version(), http::Version::HTTP_11);
        assert_eq!(response.status(), http::StatusCode::OK);
        server.await.unwrap();
    }

    #[test]
    fn transport_uses_native_connect_headers() {
        let request = cursor_request(
            "https://cursor.example/run",
            "secret",
            true,
            CursorTransport::Http2,
        )
        .build()
        .unwrap();
        assert_eq!(
            request.headers()["content-type"],
            "application/connect+proto"
        );
        assert_eq!(request.headers()["connect-protocol-version"], "1");
        assert_eq!(request.headers()["authorization"], "Bearer secret");
    }
}
