//! What the Rust crate makes of the oracle cases. The Blood program in `blood/oracle/agent-cases`
//! prints the same lines; `blood/oracle/agent_check.sh` compares them.

use kiss_agent::config::{AfterToolCallResult, AgentContext, AgentLoopConfig};
use kiss_agent::event_json::agent_event_json;
use kiss_agent::tools::truncate;
use kiss_agent::tools::{bash::BashTool, edit::EditTool, read::ReadTool, write::WriteTool};
use kiss_agent::{
    AgentEvent, AgentMessage, AgentTool, BeforeToolCallResult, DynTool, EventSink, ExecutionMode,
    ToolResult, ToolUpdateSink, TurnUpdate, convert_to_llm,
};
use kiss_ai::{
    AssistantEvent, AssistantMessage, ContentBlock, EventStream, Model, StopReason, ThinkingLevel,
};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::io::Write as _;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

fn emit(line: String) {
    let mut out = std::io::stdout().lock();
    out.write_all(line.as_bytes()).unwrap();
    out.write_all(b"\n").unwrap();
}

fn lines(path: &str) -> Vec<Value> {
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn messages_of(value: &Value) -> Vec<AgentMessage> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .map(|m| serde_json::from_value(m.clone()).unwrap())
        .collect()
}

/// The schema of the tool `typed`, whose calls need coercion and validation.
const TYPED: &str = r#"{"type":"object","properties":{"value":{"type":"string"},"count":{"type":"integer"},"paths":{"type":"array","items":{"type":"string"}},"force":{"type":"boolean"},"mode":{"enum":["a","b",1]}},"required":["value"]}"#;

/// The tools of the scripted conversations. Each one is described by its name.
struct ScriptTool(&'static str);

#[async_trait::async_trait]
impl AgentTool for ScriptTool {
    fn name(&self) -> &str {
        self.0
    }
    fn description(&self) -> String {
        format!("the tool {}", self.0)
    }
    fn parameters(&self) -> Value {
        if self.0 == "typed" {
            return serde_json::from_str(TYPED).unwrap();
        }
        json!({"type": "object"})
    }
    fn execution_mode(&self) -> ExecutionMode {
        if self.0 == "alone" {
            ExecutionMode::Sequential
        } else {
            ExecutionMode::Parallel
        }
    }
    fn prepare_arguments(&self, mut args: Value) -> Value {
        if self.0 == "echo" && args.get("old").is_some() {
            args = json!({"value": args["old"]});
        }
        args
    }
    async fn execute(
        &self,
        id: &str,
        args: Value,
        _cancel: CancellationToken,
        on_update: Option<ToolUpdateSink>,
    ) -> anyhow::Result<ToolResult> {
        let value = args["value"].as_str().unwrap_or_default().to_string();
        match self.0 {
            "echo" | "alone" => Ok(ToolResult::text(format!("{id}: {value}"))),
            "wait" => {
                tokio::time::sleep(Duration::from_millis(args["ms"].as_u64().unwrap_or(0))).await;
                Ok(ToolResult::text(value))
            }
            "chatty" => {
                let update = on_update.unwrap();
                update(ToolResult::text(format!("{value} 1")));
                update(ToolResult {
                    details: json!({"part": 2}),
                    ..ToolResult::text(format!("{value} 2"))
                });
                Ok(ToolResult::text(value))
            }
            "fail" => Err(anyhow::anyhow!("inner {value}").context("outer")),
            "finish" => Ok(ToolResult {
                terminate: true,
                ..ToolResult::text(value)
            }),
            "empty" => Ok(ToolResult::default()),
            "typed" => Ok(ToolResult::text(args.to_string())),
            _ => Ok(ToolResult {
                content: serde_json::from_value(args["content"].clone()).unwrap(),
                details: args["details"].clone(),
                is_error: args["isError"].as_bool().unwrap_or(false),
                usage: serde_json::from_value(args["usage"].clone()).unwrap(),
                terminate: args["terminate"].as_bool().unwrap_or(false),
            }),
        }
    }
}

fn script_tool(name: &str) -> DynTool {
    let known = [
        "echo", "alone", "wait", "chatty", "fail", "finish", "empty", "typed", "rich",
    ];
    Arc::new(ScriptTool(
        known.into_iter().find(|known| *known == name).unwrap(),
    ))
}

fn level(value: &Value) -> ThinkingLevel {
    serde_json::from_value(value.clone()).unwrap()
}

/// Sends a finished message as a stream of small pieces.
fn play(answer: &Value) -> EventStream {
    let (sink, stream) = EventStream::channel();
    let message: AssistantMessage = serde_json::from_value(answer["message"].clone()).unwrap();
    if answer["start"] == true {
        let mut partial = message.clone();
        partial.content.clear();
        partial.stop_reason = StopReason::Pending;
        sink.send(AssistantEvent::Start { partial });
    }
    if answer["pieces"] == true {
        for (content_index, block) in message.content.iter().enumerate() {
            match block {
                ContentBlock::Text { text, .. } => {
                    sink.send(AssistantEvent::TextStart { content_index });
                    for c in text.chars() {
                        sink.send(AssistantEvent::TextDelta {
                            content_index,
                            delta: c.to_string(),
                        });
                    }
                    sink.send(AssistantEvent::TextEnd {
                        content_index,
                        content: text.clone(),
                    });
                }
                ContentBlock::Thinking { thinking, .. } => {
                    sink.send(AssistantEvent::ThinkingStart { content_index });
                    sink.send(AssistantEvent::ThinkingDelta {
                        content_index,
                        delta: thinking.clone(),
                    });
                    sink.send(AssistantEvent::ThinkingEnd {
                        content_index,
                        content: thinking.clone(),
                    });
                }
                ContentBlock::ToolCall(call) => {
                    sink.send(AssistantEvent::ToolCallStart {
                        content_index,
                        tool_call: call.clone(),
                    });
                    sink.send(AssistantEvent::ToolCallDelta {
                        content_index,
                        delta: call.arguments.to_string(),
                    });
                    sink.send(AssistantEvent::ToolCallEnd {
                        content_index,
                        tool_call: call.clone(),
                    });
                }
                ContentBlock::Image { .. } => {}
            }
        }
    }
    if answer["lost"] == true {
        return stream;
    }
    match message.stop_reason {
        StopReason::Error | StopReason::Aborted => sink.error(message),
        _ => sink.done(message),
    }
    stream
}

async fn conversation(case: Value) {
    let sink: EventSink = Arc::new(|event: AgentEvent| emit(agent_event_json(&event).to_string()));
    let cancel = CancellationToken::new();
    let model: Model = serde_json::from_value(json!({
        "id": "m1", "name": "M", "api": "fake", "provider": "fake", "baseUrl": "http://localhost:0",
    }))
    .unwrap();
    let mut config = AgentLoopConfig::new(model);
    config.thinking_level = level(&case["level"]);
    config.max_tokens = case["maxTokens"].as_u64();
    config.temperature = case["temperature"].as_f64();
    config.fast_mode = case["fast"] == true;
    config.session_id = case["session"].as_str().map(str::to_string);
    if case["sequential"] == true {
        config.tool_execution = ExecutionMode::Sequential;
    }
    if let Some(limit) = case["limit"].as_u64() {
        config.max_concurrent_tools = limit as usize;
    }

    let answers: VecDeque<Value> = case["answers"].as_array().unwrap().iter().cloned().collect();
    let answers = Arc::new(Mutex::new(answers));
    config.stream_fn = Arc::new(move |model, context, options| {
        emit(
            json!({
                "request": model.id, "system": context.system_prompt, "input": context.openai_responses_input,
                "messages": context.messages, "tools": context.tools.iter().map(|t| t.name.clone()).collect::<Vec<_>>(),
                "level": options.reasoning, "maxTokens": options.max_tokens, "temperature": options.temperature,
                "fast": options.fast_mode, "session": options.session_id,
                "credential": options.credential.as_ref().map(|c| c.value().to_string()),
            })
            .to_string(),
        );
        match answers.lock().unwrap().pop_front() {
            Some(answer) => play(&answer),
            None => EventStream::channel().1,
        }
    });

    let hooks = case["hooks"].clone();
    if let Some(error) = hooks["credentialError"].as_str() {
        let error = error.to_string();
        config.get_credential = Some(Arc::new(move |_| {
            let error = error.clone();
            Box::pin(async move { Err(error) })
        }));
    } else {
        config.get_credential = Some(Arc::new(|provider| {
            Box::pin(async move {
                Ok(Some(kiss_ai::ResolvedCredential::api_key(format!(
                    "key-{provider}"
                ))))
            })
        }));
    }
    for (name, slot) in [("steering", 0), ("followUps", 1)] {
        let queue: VecDeque<Value> = case[name]
            .as_array()
            .into_iter()
            .flatten()
            .cloned()
            .collect();
        let queue = Arc::new(Mutex::new(queue));
        let hook: Arc<
            dyn Fn() -> kiss_agent::config::BoxFuture<Vec<AgentMessage>> + Send + Sync,
        > = Arc::new(move || {
            emit(format!("ask {name}"));
            let next = queue.lock().unwrap().pop_front().unwrap_or(Value::Null);
            Box::pin(async move { messages_of(&next) })
        });
        if slot == 0 {
            config.get_steering_messages = Some(hook);
        } else {
            config.get_follow_up_messages = Some(hook);
        }
    }
    {
        let hooks = hooks.clone();
        let cancel = cancel.clone();
        config.before_tool_call = Some(Arc::new(move |name, args| {
            emit(format!("before {name} {args}"));
            let value = args["value"].as_str().unwrap_or_default();
            if hooks["cancelBefore"].as_str() == Some(value) {
                cancel.cancel();
            }
            let blocked = hooks["block"].get(value).cloned();
            Box::pin(async move {
                blocked.map(|b| BeforeToolCallResult {
                    block: b["block"] == true,
                    reason: b["reason"].as_str().map(str::to_string),
                    terminate: b["terminate"] == true,
                })
            })
        }));
    }
    {
        let hooks = hooks.clone();
        let cancel = cancel.clone();
        config.after_tool_call = Some(Arc::new(move |name, args, result, is_error| {
            emit(format!("after {name} {} {is_error}", result.output_text()));
            let value = args["value"].as_str().unwrap_or_default();
            if hooks["cancelAfter"].as_str() == Some(value) {
                cancel.cancel();
            }
            let over = hooks["after"].get(value).cloned();
            Box::pin(async move {
                over.map(|o| AfterToolCallResult {
                    content: o
                        .get("content")
                        .map(|c| serde_json::from_value(c.clone()).unwrap()),
                    details: o.get("details").cloned(),
                    is_error: o["isError"].as_bool(),
                    usage: o
                        .get("usage")
                        .map(|u| serde_json::from_value(u.clone()).unwrap()),
                    terminate: o["terminate"].as_bool(),
                })
            })
        }));
    }
    // Updates by the number of the request or of the turn.
    let update_of = |list: Value, what: &'static str, cancel: CancellationToken, at: Value| {
        let count = Arc::new(Mutex::new(0u64));
        move || {
            let mut count = count.lock().unwrap();
            let now = *count;
            *count += 1;
            if at.as_u64() == Some(now) {
                cancel.cancel();
            }
            let update = list.get(now as usize).cloned().unwrap_or(Value::Null);
            (!update.is_null()).then(|| TurnUpdate {
                context: update.get("context").map(|c| AgentContext {
                    system_prompt: c["system"].as_str().unwrap_or_default().into(),
                    openai_responses_input: c["input"].as_array().cloned(),
                    messages: messages_of(&c["messages"]),
                    tools: c["tools"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|t| script_tool(t.as_str().unwrap()))
                        .collect(),
                }),
                model: update["model"].as_str().map(|id| {
                    serde_json::from_value(json!({
                        "id": id, "name": id, "api": "fake", "provider": "other", "baseUrl": "http://localhost:0",
                    }))
                    .unwrap()
                }),
                thinking_level: update.get("level").map(level),
                fast_mode: update["fast"].as_bool(),
                on_applied: (update["notify"] == true).then(|| {
                    Box::new(move |model: &Model, applied: ThinkingLevel| {
                        emit(format!("applied {what} {} {applied:?}", model.id));
                    }) as Box<dyn FnOnce(&Model, ThinkingLevel) + Send>
                }),
            })
        }
    };
    {
        let next = update_of(
            hooks["generations"].clone(),
            "generation",
            cancel.clone(),
            hooks["cancelGeneration"].clone(),
        );
        config.prepare_generation = Some(Arc::new(move |level| {
            emit(format!("generation {level:?}"));
            let update = next();
            Box::pin(async move { update })
        }));
        let next = update_of(
            hooks["turns"].clone(),
            "turn",
            cancel.clone(),
            hooks["cancelTurn"].clone(),
        );
        config.prepare_next_turn = Some(Arc::new(move |turn| {
            emit(format!(
                "turn {} {} {} {}",
                turn.message.role(),
                turn.tool_results.len(),
                turn.messages.len(),
                turn.will_continue
            ));
            let update = next();
            Box::pin(async move { update })
        }));
        let stop = hooks["stopAfter"].as_u64();
        config.should_stop_after_turn = Some(Arc::new(move |turn| {
            let enough = stop.is_some_and(|stop| turn.messages.len() as u64 >= stop);
            Box::pin(async move { enough })
        }));
    }

    let context = AgentContext {
        system_prompt: case["system"].as_str().unwrap_or_default().into(),
        openai_responses_input: case["input"].as_array().cloned(),
        messages: messages_of(&case["history"]),
        tools: case["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| script_tool(t.as_str().unwrap()))
            .collect(),
    };
    let added = if case["prompts"].is_null() {
        kiss_agent::run_agent_loop_continue(context, config, cancel, sink).await
    } else {
        kiss_agent::run_agent_loop(messages_of(&case["prompts"]), context, config, cancel, sink)
            .await
    };
    for message in added {
        emit(format!("added {}", serde_json::to_string(&message).unwrap()));
    }
}

/// Reads a message, prints it again, and prints the error of a broken one.
fn message_line(text: &str) {
    match serde_json::from_str::<Value>(text)
        .unwrap()
        .pipe(serde_json::from_value::<AgentMessage>)
    {
        Ok(message) => emit(serde_json::to_string(&message).unwrap()),
        Err(error) => emit(format!("error {error}")),
    }
}

trait Pipe: Sized {
    fn pipe<R>(self, f: impl FnOnce(Self) -> R) -> R {
        f(self)
    }
}
impl Pipe for Value {}

fn text_case(case: &Value) {
    let text = case["text"].as_str().unwrap();
    let lines = case["lines"].as_u64().unwrap() as usize;
    let bytes = case["bytes"].as_u64().unwrap() as usize;
    let shown = |r: truncate::TruncationResult| serde_json::to_string(&r).unwrap();
    emit(shown(truncate::truncate_head(text, lines, bytes)));
    emit(shown(truncate::truncate_tail(text, lines, bytes)));
    let (line, cut) = truncate::truncate_line(text, lines);
    emit(format!("{} {cut}", json!(line)));
    emit(truncate::format_size(bytes * 37));
}

/// The name of an output file is random, and its directory belongs to the machine.
fn without_random_names(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find("kiss-bash-") {
        out.push_str(&rest[..at]);
        out.push_str("kiss-bash-NAME");
        rest = &rest[at + "kiss-bash-".len() + 6..];
    }
    out + rest
}

fn sum(bytes: &[u8]) -> u64 {
    bytes.iter().fold(14_695_981_039_346_656_037, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(1_099_511_628_211)
    })
}

/// Runs the calls of one case in a fresh directory, and prints each result and the files after it.
async fn tool_case(case: Value, root: &Path) {
    let directory = root.join(case["name"].as_str().unwrap());
    std::fs::create_dir_all(&directory).unwrap();
    for (name, content) in case["files"].as_object().unwrap() {
        let path = directory.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let bytes: Vec<u8> = match content {
            Value::String(text) => text.as_bytes().to_vec(),
            Value::Array(bytes) => bytes.iter().map(|b| b.as_u64().unwrap() as u8).collect(),
            // A text that is repeated.
            _ => content["text"]
                .as_str()
                .unwrap()
                .repeat(content["times"].as_u64().unwrap() as usize)
                .into_bytes(),
        };
        std::fs::write(path, bytes).unwrap();
    }
    let mut bash = BashTool::new(directory.clone());
    if let Some(shell) = case["shell"].as_str() {
        bash.shell_path = Some(shell.into());
    }
    bash.command_prefix = case["prefix"].as_str().map(str::to_string);
    let tools: Vec<DynTool> = vec![
        Arc::new(bash),
        Arc::new(ReadTool {
            cwd: directory.clone(),
        }),
        Arc::new(WriteTool {
            cwd: directory.clone(),
        }),
        Arc::new(EditTool {
            cwd: directory.clone(),
        }),
    ];
    for call in case["calls"].as_array().unwrap() {
        let tool = tools
            .iter()
            .find(|t| t.name() == call["tool"].as_str().unwrap())
            .unwrap();
        let cancel = CancellationToken::new();
        if let Some(ms) = call["cancelMs"].as_u64() {
            let cancel = cancel.clone();
            if ms == 0 {
                cancel.cancel();
            } else {
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(ms)).await;
                    cancel.cancel();
                });
            }
        }
        let args = tool.prepare_arguments(call["args"].clone());
        let progress: Option<ToolUpdateSink> = (call["progress"] == true).then(|| {
            Arc::new(|partial: ToolResult| {
                emit(format!("progress {}", json!(partial.output_text())));
            }) as ToolUpdateSink
        });
        let result = tool.execute("1", args, cancel, progress).await;
        let (result, is_error) = match result {
            Ok(r) => {
                let is_error = r.is_error;
                (r, is_error)
            }
            Err(e) => (ToolResult::text(format!("{e:#}")), true),
        };
        let text = json!({"content": result.content, "details": result.details, "isError": is_error}).to_string();
        emit(without_random_names(&text));
        let saved = result.details["fullOutputPath"].as_str();
        if let Some(path) = saved {
            let bytes = std::fs::read(path).unwrap();
            emit(format!("saved {} {}", bytes.len(), sum(&bytes)));
            std::fs::remove_file(path).unwrap();
        }
    }
    for name in case["show"].as_array().into_iter().flatten() {
        let name = name.as_str().unwrap();
        match std::fs::read(directory.join(name)) {
            Ok(bytes) => emit(format!("file {name} {} {}", bytes.len(), sum(&bytes))),
            Err(error) => emit(format!("file {name} {error}")),
        }
    }
}

fn specs() {
    for shell in ["bash", "/bin/zsh", "/opt/pwsh", "powershell.exe", "CMD.exe"] {
        let mut bash = BashTool::new("/".into());
        bash.shell_path = Some(shell.into());
        emit(serde_json::to_string(&bash.to_def()).unwrap());
    }
    emit(serde_json::to_string(&ReadTool { cwd: "/".into() }.to_def()).unwrap());
    emit(serde_json::to_string(&WriteTool { cwd: "/".into() }.to_def()).unwrap());
    emit(serde_json::to_string(&EditTool { cwd: "/".into() }.to_def()).unwrap());
}

/// The best of `rounds` runs, in microseconds.
async fn best<F: AsyncFnMut()>(name: &str, rounds: usize, mut run: F) {
    let mut fastest = Duration::MAX;
    for _ in 0..rounds {
        let started = Instant::now();
        run().await;
        fastest = fastest.min(started.elapsed());
    }
    println!("{name}\t{:.1}", fastest.as_secs_f64() * 1e6);
}

async fn bench(root: &Path) {
    let quiet: EventSink = Arc::new(|_| {});
    let model: Model = serde_json::from_value(json!({
        "id": "m1", "name": "M", "api": "fake", "provider": "fake", "baseUrl": "http://localhost:0",
    }))
    .unwrap();
    // 200 turns with one call each, over a history of 1000 messages.
    let history: Vec<AgentMessage> = (0..1000)
        .map(|i| AgentMessage::user(format!("message {i} {}", "word ".repeat(100))))
        .collect();
    best("agent_200_turns_1000_history", 5, async || {
        let turn = Mutex::new(0);
        let mut config = AgentLoopConfig::new(model.clone());
        config.stream_fn = Arc::new(move |_, _, _| {
            let mut turn = turn.lock().unwrap();
            *turn += 1;
            let mut m = AssistantMessage::empty("fake", "fake", "m1");
            m.stop_reason = StopReason::Stop;
            if *turn <= 200 {
                m.stop_reason = StopReason::ToolUse;
                m.content.push(ContentBlock::ToolCall(kiss_ai::ToolCall {
                    id: format!("call_{turn}"),
                    name: "echo".into(),
                    arguments: json!({"value": "x"}),
                    thought_signature: None,
                    arguments_error: None,
                }));
            }
            let (sink, stream) = EventStream::channel();
            sink.send(AssistantEvent::Start { partial: m.clone() });
            sink.done(m);
            stream
        });
        let context = AgentContext {
            messages: history.clone(),
            tools: vec![script_tool("echo")],
            ..Default::default()
        };
        let added = kiss_agent::run_agent_loop(
            vec![AgentMessage::user("go")],
            context,
            config,
            CancellationToken::new(),
            quiet.clone(),
        )
        .await;
        assert_eq!(added.len(), 402);
    })
    .await;
    best("agent_batch_200_calls_10ms", 5, async || {
        let first = Mutex::new(true);
        let mut config = AgentLoopConfig::new(model.clone());
        config.stream_fn = Arc::new(move |_, _, _| {
            let mut m = AssistantMessage::empty("fake", "fake", "m1");
            m.stop_reason = StopReason::Stop;
            if std::mem::take(&mut *first.lock().unwrap()) {
                m.stop_reason = StopReason::ToolUse;
                for i in 0..200 {
                    m.content.push(ContentBlock::ToolCall(kiss_ai::ToolCall {
                        id: format!("call_{i}"),
                        name: "wait".into(),
                        arguments: json!({"value": "x", "ms": 10}),
                        thought_signature: None,
                        arguments_error: None,
                    }));
                }
            }
            let (sink, stream) = EventStream::channel();
            sink.done(m);
            stream
        });
        kiss_agent::run_agent_loop(
            vec![AgentMessage::user("go")],
            AgentContext {
                tools: vec![script_tool("wait")],
                ..Default::default()
            },
            config,
            CancellationToken::new(),
            quiet.clone(),
        )
        .await;
    })
    .await;

    let line = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\n";
    std::fs::write(root.join("large.txt"), line.repeat(200_000)).unwrap();
    let read = ReadTool { cwd: root.into() };
    let bash = BashTool::new(root.into());
    let call = async |tool: &dyn AgentTool, args: &Value| {
        let update: ToolUpdateSink = Arc::new(|_| {});
        let result = tool
            .execute("1", args.clone(), CancellationToken::new(), Some(update))
            .await
            .unwrap();
        if let Some(path) = result.details["fullOutputPath"].as_str() {
            std::fs::remove_file(path).unwrap();
        }
    };
    let args = json!({"path": "large.txt", "offset": 190_000, "limit": 50});
    best("read_offset_13mb", 11, async || call(&read, &args).await).await;
    let args = json!({"path": "large.txt", "offset": 1, "limit": 50});
    best("read_head_13mb", 11, async || call(&read, &args).await).await;
    let args = json!({"command": "true"});
    best("bash_true", 21, async || call(&bash, &args).await).await;
    let args = json!({"command": "cat large.txt"});
    best("bash_cat_13mb", 11, async || call(&bash, &args).await).await;
    let args = json!({"command": "for i in 1 2 3 4 5 6 7 8 9 10; do cat large.txt; done"});
    best("bash_cat_130mb", 5, async || call(&bash, &args).await).await;
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // One thread makes the order of events the same in every run.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    match args[0].as_str() {
        "loop" => {
            for (i, case) in lines(&args[1]).into_iter().enumerate() {
                emit(format!("# {i}"));
                runtime.block_on(conversation(case));
            }
        }
        "messages" => {
            for line in std::fs::read_to_string(&args[1]).unwrap().lines() {
                message_line(line);
            }
        }
        "convert" => {
            for case in lines(&args[1]) {
                emit(serde_json::to_string(&convert_to_llm(&messages_of(&case))).unwrap());
            }
        }
        "texts" => lines(&args[1]).iter().for_each(text_case),
        "tools" => {
            for case in lines(&args[1]) {
                emit(format!("# {}", case["name"].as_str().unwrap()));
                runtime.block_on(tool_case(case, Path::new(&args[2])));
            }
        }
        "specs" => specs(),
        "bench" => tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(bench(Path::new(&args[1]))),
        mode => panic!("unknown mode {mode}"),
    }
}
