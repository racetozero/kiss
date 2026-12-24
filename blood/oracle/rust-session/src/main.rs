//! Runs the scenarios of `session_cases.py` through the Rust `AgentSession`.
//! `blood/oracle/session-cases` does the same with the Blood package, and
//! `blood/oracle/session_check.sh` compares both.

use kiss_agent::{AgentMessage, BashExecutionMessage};
use kiss_ai::{Model, Registry, ThinkingLevel};
use kiss_coding::iterative::{JobKind, JobRequest};
use kiss_coding::{AgentSession, PromptMode, SessionEvent, SessionManager, Settings};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use tokio_util::sync::CancellationToken;

/// What the sink prints and does.
struct Watcher {
    session: OnceLock<Weak<AgentSession>>,
    triggers: Vec<Value>,
    seen: Mutex<HashMap<String, u64>>,
}

fn json<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_string(value).unwrap()
}

fn text(value: &Value, key: &str) -> String {
    value[key].as_str().unwrap_or("").to_string()
}

fn shell(command: &str, output: &str) -> AgentMessage {
    AgentMessage::BashExecution(BashExecutionMessage {
        command: command.into(),
        output: output.into(),
        exit_code: Some(0),
        cancelled: false,
        truncated: false,
        full_output_path: None,
        exclude_from_context: false,
        timestamp: 5,
    })
}

fn act(session: &AgentSession, what: &str, message: &str) {
    match what {
        "steer" => session.queue_steering(AgentMessage::user(message)),
        "follow_up" => session.queue_follow_up(AgentMessage::user(message)),
        "abort" => session.abort(),
        "shell" => {
            let id = session.manager.lock().unwrap().session_id().to_string();
            session.record_user_shell(&id, shell("ls", message));
        }
        "next_turn" => session.add_for_next_turn(AgentMessage::user(message)),
        other => panic!("unknown action {other}"),
    }
}

impl Watcher {
    fn event(&self, event: SessionEvent) {
        match &event {
            // How often a workflow announces itself and how much output comes at once depend on
            // the time.
            SessionEvent::Workflow { .. } => return,
            SessionEvent::PromptEnd { cancelled } => println!("prompt_end {cancelled}"),
            SessionEvent::SaveFailed { error } => println!("save_failed {error}"),
            _ => {}
        }
        let Some(value) = kiss_sdk::events::session_event_json(&event) else {
            return;
        };
        let kind = text(&value, "type");
        if kind == "tool_execution_update" {
            return;
        }
        println!("{value}");
        let count = {
            let mut seen = self.seen.lock().unwrap();
            let count = seen.entry(kind.clone()).or_default();
            *count += 1;
            *count
        };
        let session = self.session.get().and_then(Weak::upgrade);
        for trigger in &self.triggers {
            if let Some(session) = &session
                && trigger["event"] == kind.as_str()
                && trigger["nth"] == count
            {
                act(session, &text(trigger, "do"), &text(trigger, "text"));
            }
        }
    }
}

fn show_result(name: &str, result: anyhow::Result<String>) {
    match result {
        Ok(text) => println!("{name} {}", json(&text)),
        Err(error) => println!("{name} failed: {error:#}"),
    }
}

async fn run_op(session: &Arc<AgentSession>, op: &Value, case: &Value, work: &Path, port: &str, index: usize) {
    let message = text(op, "text");
    match op["op"].as_str().unwrap() {
        "prompt" => {
            let mode = if op["mode"] == "workflow" { PromptMode::Workflow } else { PromptMode::Ordinary };
            session.prompt_with_mode(vec![AgentMessage::user(message)], mode).await;
        }
        "compact" => {
            if let Err(error) = session.compact(op["instructions"].as_str().map(str::to_string)).await {
                println!("compact failed: {error}");
            }
        }
        "model" => session.set_model(model(&case[text(op, "which").as_str()], port, index)),
        "level" => session.set_thinking_level(ThinkingLevel::parse(&text(op, "level")).unwrap()),
        "advisor" => session.set_advisor(Some((model(&case["other"], port, index), ThinkingLevel::High))),
        "navigate" => {
            let target: Option<String> = {
                let manager = session.manager.lock().unwrap();
                let count = manager.entry_count().max(1);
                let entry = manager.entries().nth(op["pick"].as_u64().unwrap() as usize % count);
                entry.map(|entry| entry.unwrap().id().to_string())
            };
            let Some(target) = target else { return };
            match session.navigate_tree(&target, op["summarize"] == true, None, CancellationToken::new()).await {
                Ok(done) => println!("navigate {} {} {}", json(&done.editor_text), done.summarized, done.cancelled),
                Err(error) => println!("navigate failed: {error:#}"),
            }
        }
        "shell" => {
            let id = session.manager.lock().unwrap().session_id().to_string();
            session.record_user_shell(&id, shell(&text(op, "command"), &text(op, "output")));
        }
        "next_turn" => act(session, "next_turn", &message),
        "btw" => show_result("btw", session.answer_btw(&message, CancellationToken::new()).await.map(|a| a.text)),
        "title" => show_result("title", session.generate_session_title(&message, CancellationToken::new()).await),
        "recap" => show_result("recap", session.generate_recap(Some(&message), CancellationToken::new()).await.map(|a| a.text)),
        "new" => println!("new {}", session.new_session().is_ok()),
        "fork" => println!(
            "fork {}",
            session.replace_manager(|current| current.fork_active_branch(current.leaf_id(), true)).is_ok()
        ),
        "job" => {
            let kind = if op["kind"] == "loop" { JobKind::Loop } else { JobKind::Autoresearch };
            let request = JobRequest::parse(kind, &text(op, "arguments")).unwrap();
            let job = match session.iterative_jobs().unwrap().start(kind, request) {
                Ok(job) => job,
                Err(error) => return println!("job failed: {error:#}"),
            };
            let mut updates = job.subscribe();
            while !job.snapshot().status.is_finished() && !job.is_paused() {
                updates.changed().await.unwrap();
            }
            let now = job.snapshot();
            println!(
                "job {} {} {} {} {}",
                now.status.label(),
                now.iteration,
                now.tokens,
                json(&now.latest_result),
                json(&now.error)
            );
        }
        "show" => println!("{}", std::fs::read_to_string(work.join(text(op, "path"))).unwrap()),
        other => panic!("unknown operation {other}"),
    }
}

fn model(value: &Value, port: &str, index: usize) -> Model {
    let mut value = value.clone();
    value["baseUrl"] = format!("http://127.0.0.1:{port}/case/{index}/v1").into();
    serde_json::from_value(value).unwrap()
}

async fn run_case(case: &Value, index: usize, files: &Path, port: &str) {
    println!("=== case {index} {}", text(case, "name"));
    let folder = files.join(index.to_string());
    let work = folder.join("work");
    let settings: Settings = serde_json::from_value(case["settings"].clone()).unwrap();
    let mut manager = SessionManager::create(&work, Some(folder.join("sessions"))).unwrap();
    for message in case["history"].as_array().unwrap() {
        manager.append_message(serde_json::from_value(message.clone()).unwrap()).unwrap();
    }
    let names: Vec<String> = serde_json::from_value(case["tools"].clone()).unwrap();
    let tools = kiss_sdk::tools::build_tools(&names, &work, &settings, None);
    let watcher = Arc::new(Watcher {
        session: OnceLock::new(),
        triggers: case["triggers"].as_array().unwrap().clone(),
        seen: Mutex::default(),
    });
    let sink = watcher.clone();
    let session = AgentSession::new(
        manager,
        tools,
        Registry::load(None),
        settings,
        "SESSION PROMPT".into(),
        model(&case["model"], port, index),
        ThinkingLevel::Off,
        Some(("scripted".into(), "secret".into())),
        Arc::new(move |event| sink.event(event)),
    );
    watcher.session.set(Arc::downgrade(&session)).unwrap();
    for op in case["ops"].as_array().unwrap() {
        println!("op {}", text(op, "op"));
        run_op(&session, op, case, &work, port, index).await;
        println!("queued {}", json(&session.reclaim_queued()));
        let (used, window) = session.context_usage();
        println!("after {} {used} {window} {}", session.is_running(), json(&session.totals()));
        let messages = session.manager.lock().unwrap().build_session_context().messages;
        println!("context {}", json(&messages));
    }
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let files = PathBuf::from(&args[1]);
    for (index, line) in std::fs::read_to_string(&args[0]).unwrap().lines().enumerate() {
        run_case(&serde_json::from_str(line).unwrap(), index, &files, &args[2]).await;
    }
}
