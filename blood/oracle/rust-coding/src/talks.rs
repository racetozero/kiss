//! Conversations: estimates, cuts, summary requests, the advisor and the decision models.

use crate::{advisor, compaction, context_file, decision};
use kiss_agent::AgentMessage;
use kiss_ai::{AssistantMessage, EventStream, Message, Model, StopReason, UserContent};
use kiss_coding::SessionManager;
use serde_json::Value;
use std::path::Path;
use std::sync::{Arc, Mutex};

fn model() -> Model {
    serde_json::from_str(r#"{"id":"gpt-test","name":"GPT","api":"openai-responses","provider":"openai","baseUrl":"https://api.openai.com/v1","reasoning":true,"input":["text"],"cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0},"contextWindow":100000,"maxTokens":1000}"#).unwrap()
}

/// The prompt that a summary request sends.
fn summary_prompt(text: &str, previous: Option<&str>, custom: Option<&str>, continuation: bool) -> String {
    let seen = Arc::new(Mutex::new(String::new()));
    let saved = seen.clone();
    let send: kiss_agent::StreamFn = Arc::new(move |_, context, _| {
        if let Message::User(user) = &context.messages[0]
            && let UserContent::Text(text) = &user.content
        {
            *saved.lock().unwrap() = text.clone();
        }
        let (sink, stream) = EventStream::channel();
        let mut message = AssistantMessage::empty("a", "b", "c");
        message.stop_reason = StopReason::Stop;
        sink.done(message);
        stream
    });
    tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(compaction::generate_summary(
            &send,
            &model(),
            None,
            text,
            previous,
            custom,
            continuation,
            tokio_util::sync::CancellationToken::new(),
        ))
        .unwrap();
    seen.lock().unwrap().clone()
}

/// Each line of `path` is a case with messages and numbers.
pub fn run(path: &str) {
    for (index, line) in std::fs::read_to_string(path).unwrap().lines().enumerate() {
        let case: Value = serde_json::from_str(line).unwrap();
        let messages: Vec<AgentMessage> = serde_json::from_value(case["messages"].clone()).unwrap();
        let number = |key: &str| case[key].as_u64().unwrap();
        println!("case {index}");
        let each: Vec<u64> = messages.iter().map(compaction::estimate_message_tokens).collect();
        println!("tokens {each:?} {}", compaction::estimate_context_tokens(&messages));
        println!(
            "since {}",
            compaction::estimate_context_tokens_iter(messages.iter(), Some(number("since") as i64))
        );
        let plan = compaction::plan_compaction(&messages, number("keep"));
        println!(
            "plan {} {} {} {} {}",
            plan.to_summarize.len(),
            plan.turn_prefix.len(),
            plan.kept.len(),
            plan.is_split_turn,
            plan.tokens_before
        );
        let text = compaction::serialize_agent_messages(&messages);
        println!("text {text}");
        let (read, modified) = compaction::extract_file_ops(&messages);
        println!("files {}", compaction::file_ops_details(&read, &modified));
        println!(
            "prompt {}",
            summary_prompt(&text, case["previous"].as_str(), case["custom"].as_str(), case["continuation"] == true)
        );
        println!(
            "advisor {}",
            advisor::advisor_prompt("You are <kiss>. ü ü ü ü", &messages, number("bytes") as usize)
        );
        decision::show(&messages, number("pinned") as usize, case["answers"].as_str().unwrap(), &model());
        decision::reasoning(case["reasoning"].as_str().unwrap());
    }
    println!("{}", advisor::advisor_system_prompt(7));
}

/// Edits of the experimental context file.
pub fn live(path: &str) {
    for (index, line) in std::fs::read_to_string(path).unwrap().lines().enumerate() {
        let case: Value = serde_json::from_str(line).unwrap();
        println!("case {index}");
        let mut manager = SessionManager::in_memory(Path::new("/work"));
        let mut file = context_file::ContextFile::new().unwrap();
        if index == 0 {
            println!("{}", file.instructions(1234).replace(&file.path.display().to_string(), "FILE"));
        }
        for step in case.as_array().unwrap() {
            if let Some(message) = step.get("message") {
                manager
                    .append_message(serde_json::from_value(message.clone()).unwrap())
                    .unwrap();
            }
            if let Some(text) = step["write"].as_str() {
                std::fs::write(&file.path, text).unwrap();
            }
            match file.sync(&mut manager) {
                Ok(changed) => println!("sync {changed} {}", manager.entry_count()),
                Err(error) => println!(
                    "error {}",
                    format!("{error:#}").replace(&file.path.display().to_string(), "FILE")
                ),
            }
            println!("{}", std::fs::read_to_string(&file.path).unwrap());
        }
    }
}
