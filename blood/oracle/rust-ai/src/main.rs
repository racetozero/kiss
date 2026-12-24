//! What the Rust crate makes of the oracle cases. The Blood programs in `blood/oracle/ai-*` print
//! the same lines; `blood/oracle/ai_check.sh` compares them.

mod signin;
mod tls;

use kiss_ai::auth::accounts;
use kiss_ai::json_salvage::{parse_salvage, parse_tool_arguments};
use kiss_ai::sse::SseParser;
use kiss_ai::{
    AssistantEvent, Context, Message, Model, Registry, ResolvedCredential, StreamOptions,
    ThinkingLevel, ToolChoice, stream_simple,
};
use serde_json::{Value, json};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;

fn quoted(text: &str) -> String {
    serde_json::to_string(text).unwrap()
}

fn models() {
    let registry = Registry::load(None);
    for model in registry.all() {
        println!("{}", serde_json::to_string(model).unwrap());
    }
    for (index, model) in registry.available_models() {
        println!(
            "{index} {}/{}\t{}\tctx {}k",
            model.provider,
            model.id,
            model.display_name(),
            model.context_window / 1000
        );
    }
    for problem in &registry.problems {
        println!("problem {problem}");
    }
    for provider in kiss_ai::registry::BUILTIN_PROVIDER_IDS {
        let default = registry.provider_default(provider).map(|model| model.id);
        println!(
            "{provider} {default:?} {} {}",
            registry.signed_in(provider),
            registry.credential_provider(provider)
        );
    }
}

fn patterns(path: &str) {
    let registry = Registry::load(None);
    for line in std::fs::read_to_string(path).unwrap().lines() {
        let (provider, pattern) = line.split_once('\t').unwrap();
        let provider = (!provider.is_empty()).then_some(provider);
        match registry.resolve(pattern, provider) {
            Some((model, level)) => println!(
                "{}/{} {}",
                model.provider,
                model.id,
                level.map_or("-", |level| match level {
                    ThinkingLevel::Off => "off",
                    ThinkingLevel::Minimal => "minimal",
                    ThinkingLevel::Low => "low",
                    ThinkingLevel::Medium => "medium",
                    ThinkingLevel::High => "high",
                    ThinkingLevel::Xhigh => "xhigh",
                    ThinkingLevel::Max => "max",
                })
            ),
            None => println!("none"),
        }
        let matched = registry.match_patterns(&[pattern.to_string()]);
        let ids: Vec<_> = matched
            .iter()
            .map(|model| format!("{}/{}", model.provider, model.id))
            .collect();
        println!("  {} {}", ids.len(), ids.join(" "));
    }
}

/// One line per NUL-separated case; the first byte names the function.
fn texts(path: &str) {
    for case in std::fs::read(path).unwrap().split(|byte| *byte == 0) {
        let Some((kind, bytes)) = case.split_first() else {
            continue;
        };
        let text = String::from_utf8_lossy(bytes);
        match kind {
            b's' => println!(
                "{}",
                parse_salvage(&text).map_or("none".into(), |value| value.to_string())
            ),
            b'a' => match parse_tool_arguments(&text) {
                Ok(value) => println!("{value}"),
                Err(error) => println!("error {}", quoted(&error)),
            },
            b'm' => {
                let value: Value = serde_json::from_str(&text).unwrap();
                match serde_json::from_value::<Message>(value) {
                    Ok(message) => println!("{}", serde_json::to_string(&message).unwrap()),
                    Err(error) => println!("error {error}"),
                }
            }
            b'l' => println!("{:?}", accounts::rate_limit_retry_after(&text).map(|hint| hint.map(|d| d.as_secs()))),
            // Chunks are separated by the byte 1.
            b'e' => {
                let mut parser = SseParser::new();
                let mut events = Vec::new();
                for chunk in bytes.split(|byte| *byte == 1) {
                    parser.feed(chunk, &mut events);
                }
                parser.finish(&mut events);
                let line: Vec<_> = events
                    .iter()
                    .map(|event| {
                        format!(
                            "{}:{}",
                            event.event.as_deref().map_or("-".into(), quoted),
                            quoted(&event.data)
                        )
                    })
                    .collect();
                println!("{}", line.join(" "));
            }
            _ => unreachable!(),
        }
    }
}

fn options(value: &Value) -> StreamOptions {
    let credential = value["credential"].as_str().map(|text| match text.strip_prefix("bearer ") {
        Some(token) => ResolvedCredential::bearer(token),
        None => ResolvedCredential::api_key(text),
    });
    StreamOptions {
        credential,
        temperature: value["temperature"].as_f64(),
        sampling_params: value["samplingParams"]
            .as_object()
            .map(|params| params.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
            .unwrap_or_default(),
        max_tokens: value["maxTokens"].as_u64(),
        reasoning: value["reasoning"]
            .as_str()
            .and_then(ThinkingLevel::parse)
            .unwrap_or_default(),
        tool_choice: value["toolChoice"].as_str().map(|choice| match choice {
            "auto" => ToolChoice::Auto,
            "none" => ToolChoice::None,
            "required" => ToolChoice::Required,
            name => ToolChoice::Function(name.into()),
        }),
        fast_mode: value["fastMode"] == true,
        session_id: value["sessionId"].as_str().map(str::to_string),
        disable_continuation: value["disableContinuation"] == true,
        transport: serde_json::from_value(value["transport"].clone()).unwrap_or_default(),
        ..Default::default()
    }
}

/// A message without the time that it was made.
fn timeless(message: &kiss_ai::AssistantMessage) -> String {
    let mut message = message.clone();
    message.timestamp = 0;
    serde_json::to_string(&message).unwrap()
}

fn event_line(event: &AssistantEvent) -> String {
    let call = |call: &kiss_ai::ToolCall| serde_json::to_string(call).unwrap();
    match event {
        AssistantEvent::Start { partial } => format!("start {}", timeless(partial)),
        AssistantEvent::TextStart { content_index } => format!("text+ {content_index}"),
        AssistantEvent::TextDelta { content_index, delta } => {
            format!("text {content_index} {}", quoted(delta))
        }
        AssistantEvent::TextEnd { content_index, content } => {
            format!("text- {content_index} {}", quoted(content))
        }
        AssistantEvent::ThinkingStart { content_index } => format!("think+ {content_index}"),
        AssistantEvent::ThinkingDelta { content_index, delta } => {
            format!("think {content_index} {}", quoted(delta))
        }
        AssistantEvent::ThinkingEnd { content_index, content } => {
            format!("think- {content_index} {}", quoted(content))
        }
        AssistantEvent::ToolCallStart { content_index, tool_call } => {
            format!("call+ {content_index} {}", call(tool_call))
        }
        AssistantEvent::ToolCallDelta { content_index, delta } => {
            format!("call {content_index} {}", quoted(delta))
        }
        AssistantEvent::ToolCallEnd { content_index, tool_call } => {
            format!("call- {content_index} {}", call(tool_call))
        }
        AssistantEvent::Done { message, .. } => format!("done {}", timeless(message)),
        AssistantEvent::Error { message, .. } => format!("error {}", timeless(message)),
    }
}

/// The request line, the headers that matter, and the body.
fn request_text(request: &[u8], split: usize) -> String {
    let head = String::from_utf8_lossy(&request[..split]).into_owned();
    let mut lines = head.lines();
    let first = lines.next().unwrap();
    let signed = head.to_ascii_lowercase().contains("\nx-amz-date:");
    let mut headers: Vec<String> = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.to_ascii_lowercase(), value.trim().to_string()))
        .filter(|(name, value)| {
            // The check of an AWS signature needs the host and leaves out what only the AWS SDK sends.
            !matches!(name.as_str(), "accept-encoding" | "connection" | "amz-sdk-invocation-id" | "amz-sdk-request" | "x-amz-user-agent")
                && (signed || name != "host")
                && !(name == "user-agent" && value.starts_with("aws-sdk-rust"))
                && !(name == "accept" && value == "*/*")
        })
        .map(|(name, value)| {
            // The Claude Code form sends a random request ID.
            let random = name == "x-client-request-id" && (value.len() == 36 || value.len() == 32)
                || name == "session-id" && value.len() == 32
                || name == "sec-websocket-key";
            format!("> {name}: {}", if random { "random" } else { &value })
        })
        .collect();
    headers.sort();
    format!("> {first}\n{}\n> {}", headers.join("\n"), String::from_utf8_lossy(&request[split..]))
}

/// One step of a WebSocket conversation. Answers false when the client left.
async fn socket_step(socket: &mut tokio::net::TcpStream, head: &[u8], step: &serde_json::Map<String, Value>) -> bool {
    let frame = |op: u8, body: &[u8]| {
        let mut out = vec![0x80 | op];
        match body.len() {
            n if n < 126 => out.push(n as u8),
            n if n < 65536 => {
                out.push(126);
                out.extend_from_slice(&(n as u16).to_be_bytes());
            }
            n => {
                out.push(127);
                out.extend_from_slice(&(n as u64).to_be_bytes());
            }
        }
        out.extend_from_slice(body);
        out
    };
    let out = if let Some(raw) = step.get("raw") {
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD.decode(raw.as_str().unwrap()).unwrap()
    } else if let Some(more) = step.get("upgrade") {
        let head = String::from_utf8_lossy(head);
        let key = head.lines().find_map(|line| line.split_once(':').filter(|(name, _)| name.eq_ignore_ascii_case("sec-websocket-key"))).unwrap().1.trim();
        let accept = tokio_tungstenite::tungstenite::handshake::derive_accept_key(key.as_bytes());
        format!("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n{}\r\n", more.as_str().unwrap()).into_bytes()
    } else if let Some(text) = step.get("frame") {
        frame(1, text.as_str().unwrap().as_bytes())
    } else if let Some(close) = step.get("close") {
        let mut body = (close[0].as_u64().unwrap() as u16).to_be_bytes().to_vec();
        body.extend_from_slice(close[1].as_str().unwrap().as_bytes());
        frame(8, &body)
    } else {
        let Ok(first) = socket.read_u8().await else { return false };
        let short = socket.read_u8().await.unwrap() & 0x7f;
        let length = match short {
            126 => socket.read_u16().await.unwrap() as usize,
            127 => socket.read_u64().await.unwrap() as usize,
            n => n as usize,
        };
        let mask = socket.read_u32().await.unwrap().to_be_bytes();
        let mut body = vec![0; length];
        socket.read_exact(&mut body).await.unwrap();
        body.iter_mut().enumerate().for_each(|(i, byte)| *byte ^= mask[i % 4]);
        if first & 15 != 1 {
            return false;
        }
        println!("ws> {}", String::from_utf8(body).unwrap());
        return true;
    };
    socket.write_all(&out).await.is_ok()
}

async fn serve(listener: &TcpListener, replies: &[Value]) {
    serve_into(listener, replies, &|text| println!("{text}")).await
}

/// Answers one request with each reply, and gives the text of each request to `keep`.
async fn serve_into(listener: &TcpListener, replies: &[Value], keep: &(dyn Fn(String) + Send + Sync)) {
    for reply in replies {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        let mut buffer = [0; 16384];
        let split = loop {
            let read = socket.read(&mut buffer).await.unwrap();
            request.extend_from_slice(&buffer[..read]);
            if let Some(at) = request.windows(4).position(|part| part == b"\r\n\r\n") {
                break at + 4;
            }
        };
        let length: usize = String::from_utf8_lossy(&request[..split])
            .lines()
            .find_map(|line| line.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse().unwrap()))
            .unwrap_or(0);
        while request.len() < split + length {
            let read = socket.read(&mut buffer).await.unwrap();
            request.extend_from_slice(&buffer[..read]);
        }
        keep(request_text(&request, split));
        for step in reply.as_array().unwrap() {
            match step {
                Value::Object(step) => {
                    if !socket_step(&mut socket, &request[..split], step).await {
                        break;
                    }
                }
                Value::String(text) => {
                    if socket.write_all(text.as_bytes()).await.is_err() {
                        break;
                    }
                }
                wait => tokio::time::sleep(Duration::from_millis(wait.as_u64().unwrap())).await,
            }
        }
    }
}

async fn streams(path: &str) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let mut last: Option<kiss_ai::AssistantMessage> = None;
    for (number, line) in std::fs::read_to_string(path).unwrap().lines().enumerate() {
        let case: Value = serde_json::from_str(line).unwrap();
        println!("# {number}");
        let mut model: Model = serde_json::from_value(case["model"].clone()).unwrap();
        model.base_url = format!("{base}{}", model.base_url);
        let mut context = Context {
            system_prompt: case["system"].as_str().map(str::to_string),
            openai_responses_input: case["responsesInput"].as_array().cloned(),
            messages: serde_json::from_value(case["messages"].clone()).unwrap(),
            tools: serde_json::from_value(case["tools"].clone()).unwrap(),
        };
        // The next turn of a conversation: the last reply and a new prompt follow the messages.
        if case["appendReply"] == true {
            context.messages.extend(last.take().map(Message::Assistant));
            context.messages.push(
                serde_json::from_value(json!({"role": "user", "content": "next", "timestamp": 60}))
                    .unwrap(),
            );
        }
        let mut options = options(&case["options"]);
        let one = [case["options"]["transport"].clone()];
        let turns = case["turns"].as_array().map_or(&one[..], Vec::as_slice);
        let cancel_at = case["cancelAt"].as_u64().unwrap_or(u64::MAX);
        let mut lines = Vec::new();
        let read = async {
            for (turn, transport) in turns.iter().enumerate() {
                if turn > 0 {
                    context.messages.extend(last.clone().map(Message::Assistant));
                    context.messages.push(serde_json::from_value(json!({"role": "user", "content": "next", "timestamp": 60})).unwrap());
                }
                options.transport = serde_json::from_value(transport.clone()).unwrap_or_default();
                let mut stream = stream_simple(&model, &context, &options);
                while let Some(event) = stream.next().await {
                    lines.push(event_line(&event));
                    last = event.terminal_message().cloned().or(last.take());
                    if lines.len() as u64 == cancel_at {
                        options.cancel.cancel();
                    }
                }
            }
        };
        tokio::join!(read, serve(&listener, case["replies"].as_array().unwrap()));
        println!("{}", lines.join("\n"));
    }
}

/// Runs the public credential functions on the home directory of the process.
/// Sends one request with each API of each provider to `endpoint`.
async fn probe(endpoint: &str) {
    let mut models = std::collections::BTreeMap::new();
    for model in Registry::from_builtin().all() {
        models.entry((model.provider.clone(), model.api.clone())).or_insert_with(|| model.clone());
    }
    let mut case = 0;
    for mut model in models.into_values() {
        let sockets = matches!(model.api.as_str(), "openai-codex-responses" | "azure-openai-responses") || model.provider == "openai" && model.api == "openai-responses";
        for websocket in if sockets { vec![false, true] } else { vec![false] } {
            model.base_url = if model.provider == "cursor" { format!("{endpoint}/proxy-case-{case}") } else { endpoint.into() };
            model.id = format!("proxy-case-{case}");
            model.headers.insert("x-kiss-proxy-case".into(), case.to_string());
            let key = if model.provider == "openai-codex" { "e30.eyJodHRwczovL2FwaS5vcGVuYWkuY29tL2F1dGgiOnsiY2hhdGdwdF9hY2NvdW50X2lkIjoidGVzdC1hY2NvdW50In19.test" } else { "test-key" };
            let options = StreamOptions {
                credential: Some(ResolvedCredential::api_key(key)),
                transport: if websocket { kiss_ai::Transport::WebSocket } else { kiss_ai::Transport::Sse },
                max_tokens: Some(16),
                ..Default::default()
            };
            let context = Context { messages: vec![serde_json::from_value(json!({"role": "user", "content": "TLS proxy test", "timestamp": 0})).unwrap()], ..Default::default() };
            let error = match tokio::time::timeout(Duration::from_secs(3), stream_simple(&model, &context, &options).result()).await {
                Ok(reply) => reply.error_message.clone().unwrap_or_else(|| reply.text()),
                Err(_) => "request timed out".into(),
            };
            println!("{}", json!({"case": case, "provider": model.provider, "api": model.api, "websocket": websocket, "error": error}));
            case += 1;
        }
    }
}

/// Plays the turns of each Cursor case against `endpoint`, and prints what the user sees.
async fn cursor(path: &str, endpoint: &str) {
    for (number, line) in std::fs::read_to_string(path).unwrap().lines().enumerate() {
        println!("# {number}");
        let case: Value = serde_json::from_str(line).unwrap();
        let mut model: Model = serde_json::from_value(case["model"].clone()).unwrap();
        model.base_url = format!("{endpoint}/proxy-case-{number}");
        let mut context = Context {
            system_prompt: case["system"].as_str().map(str::to_string),
            messages: serde_json::from_value(case["messages"].clone()).unwrap(),
            tools: serde_json::from_value(case["tools"].clone()).unwrap(),
            ..Default::default()
        };
        let options = options(&case["options"]);
        let mut results = case["results"].as_array().unwrap().iter();
        loop {
            let mut stream = stream_simple(&model, &context, &options);
            while let Some(event) = stream.next().await {
                println!("{}", event_line(&event));
            }
            let reply = stream.result().await;
            let call = reply.tool_calls().next().map(|call| (call.id.clone(), call.name.clone()));
            let (Some((id, name)), Some(result)) = (call, results.next()) else { break };
            context.messages.push(Message::Assistant(reply));
            let mut result = result.clone();
            result["role"] = json!("toolResult");
            result["toolCallId"] = json!(id);
            result["toolName"] = json!(name);
            result["timestamp"] = json!(0);
            context.messages.push(serde_json::from_value(result).unwrap());
        }
    }
}

fn accounts_file() {
    use kiss_ai::auth;
    let show = |step: &str| {
        let folder = kiss_ai::paths::agent_dir().unwrap();
        for file in ["auth.json", "accounts.json"] {
            let text = std::fs::read_to_string(folder.join(file)).unwrap_or_default();
            let mut value: Value = serde_json::from_str(&text).unwrap_or(json!(null));
            if let Some(pools) = value.as_object_mut().filter(|_| file == "accounts.json") {
                for pool in pools.values_mut() {
                    for account in pool["accounts"].as_array_mut().unwrap() {
                        account["addedAt"] = json!(0);
                        if account.get("limitedUntil").is_some() {
                            account["limitedUntil"] = json!(1);
                        }
                    }
                    if pool["add_state"].is_object() {
                        pool["add_state"] = json!("open");
                    }
                }
            }
            println!("{step} {file}\n{}", serde_json::to_string_pretty(&value).unwrap());
        }
    };
    let login = |access: &str| auth::OAuthCredential {
        kind: "oauth".into(),
        access: access.into(),
        refresh: format!("{access}-refresh"),
        expires: 4_000_000_000_000,
        account_id: "id".into(),
        client_id: None,
        available_model_ids: Some(vec!["m".into()]),
        dpop_key: None,
        dpop_nonce: None,
        gateway: None,
    };
    auth::store_api_key("zai", "k\"1").unwrap();
    auth::store_gateway_credential("snowflake-cortex", " tok ", "https://a.snowflakecomputing.com").unwrap();
    auth::store_azure_entra_id().unwrap();
    auth::store_oauth("openai-codex", login("one")).unwrap();
    show("stored");
    accounts::begin_add("openai-codex").unwrap();
    show("begun");
    auth::store_oauth("openai-codex", login("two")).unwrap();
    show("logged in");
    let added = accounts::finish_add("openai-codex", Some(" work ")).unwrap().unwrap();
    println!("{}", accounts::added_message("openai-codex", &added));
    show("added");
    let switch = accounts::mark_limited_and_rotate("openai-codex", "one", Some(Duration::from_secs(5))).unwrap().unwrap();
    println!("{} {} {} {} {}", switch.from, switch.to, switch.index, switch.total, switch.retry_after_secs);
    show("rotated");
    for error in [
        accounts::activate("openai-codex", 7).unwrap_err(),
        accounts::activate("nobody", 0).unwrap_err(),
        auth::store_gateway_credential("zai", "k", "https://a.b").unwrap_err(),
        auth::store_gateway_credential("databricks-unity-gateway", "k", "https://a.b/c").unwrap_err(),
    ] {
        println!("{error:#}");
    }
    accounts::remove("openai-codex", 1).unwrap();
    show("removed");
    println!("{} {}", auth::remove_api_key("openai-codex").unwrap(), auth::remove_api_key("openai-codex").unwrap());
    show("logged out");
    println!("{:?}", auth::stored_provider_ids());
}

fn bench(path: &str) {
    let time = |name: &str, runs: u32, work: &mut dyn FnMut() -> usize| {
        let mut best = Duration::MAX;
        for _ in 0..15 {
            let started = Instant::now();
            for _ in 0..runs {
                std::hint::black_box(work());
            }
            best = best.min(started.elapsed() / runs);
        }
        println!("{name}: {:.1} us", best.as_nanos() as f64 / 1000.0);
    };
    time("registry load", 5, &mut || Registry::from_builtin().all().len());
    let registry = Registry::from_builtin();
    time("resolve provider/id", 20, &mut || {
        registry.resolve("anthropic/claude-opus-5-5", None).unwrap().0.id.len()
    });
    time("resolve a part of a name", 20, &mut || {
        registry.resolve("sonnet:high", None).unwrap().0.id.len()
    });
    let thirty: Vec<String> = registry
        .all()
        .iter()
        .step_by(registry.all().len() / 30)
        .take(30)
        .map(|model| format!("{}/{}", model.provider, model.id))
        .collect();
    time("match 30 patterns", 3, &mut || registry.match_patterns(&thirty).len());
    let messages = std::fs::read_to_string(path).unwrap();
    time("read 2000 messages", 1, &mut || {
        messages.lines().map(|line| serde_json::from_str::<Message>(line).unwrap()).count()
    });
    let parsed: Vec<Message> = messages.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    time("write 2000 messages", 1, &mut || {
        parsed.iter().map(|message| serde_json::to_string(message).unwrap().len()).sum()
    });
}

/// Streams one large reply several times and prints the best time.
async fn bench_stream(api: &str) {
    const DELTAS: usize = 20_000;
    let mut body = String::new();
    if api == "anthropic-messages" {
        body.push_str("event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"m\",\"model\":\"m\",\"usage\":{\"input_tokens\":1}}}\n\nevent: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n");
        for _ in 0..DELTAS {
            body.push_str("event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"01234567890123456789\"}}\n\n");
        }
        body.push_str("event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":1}}\n\nevent: message_stop\ndata: {\"type\":\"message_stop\"}\n\n");
    } else {
        for _ in 0..DELTAS {
            body.push_str("data: {\"id\":\"chatcmpl-1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"01234567890123456789\"},\"finish_reason\":null}],\"usage\":null}\n\n");
        }
        body.push_str("data: {\"id\":\"chatcmpl-1\",\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n");
    }
    let reply = format!("HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let model: Model = serde_json::from_value(json!({"id": "m", "api": api, "provider": "p", "baseUrl": base})).unwrap();
    let options = StreamOptions { credential: Some(ResolvedCredential::api_key("k")), ..Default::default() };
    let mut best = Duration::MAX;
    for _ in 0..15 {
        let (context, mut events) = (Context::default(), 0);
        let started = Instant::now();
        let read = async {
            let mut stream = stream_simple(&model, &context, &options);
            while stream.next().await.is_some() {
                events += 1;
            }
        };
        let write = async {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buffer = [0; 16384];
            let _ = socket.read(&mut buffer).await.unwrap();
            socket.write_all(reply.as_bytes()).await.unwrap();
        };
        tokio::join!(read, write);
        assert!(events > DELTAS);
        best = best.min(started.elapsed());
    }
    println!("{api} {DELTAS} deltas: {:.1} ms", best.as_nanos() as f64 / 1e6);
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let path = args.get(1).map_or("", String::as_str);
    match args[0].as_str() {
        "models" => models(),
        "patterns" => patterns(path),
        "texts" => texts(path),
        "streams" | "rest" | "bedrock" | "sockets" => streams(path).await,
        "accounts" => accounts_file(),
        "signin" => signin::signins(path).await,
        "proofs" => signin::proofs(path),
        "external" => signin::externals(path),
        "credential" => signin::credential(path).await,
        "matrix" => std::process::exit(i32::from(tls::matrix(path).await > 0)),
        "cursor-runs" => tls::cursor(path, &args[2]).await,
        "host-flows" => tls::hosts(path, &args[2]).await,
        "hosted" => signin::hosted(path).await,
        "probe" => probe(path).await,
        "cursor" => cursor(path, &args[2]).await,
        "bench" => bench(path),
        "bench-stream" => bench_stream(path).await,
        other => panic!("unknown mode {other}"),
    }
}
