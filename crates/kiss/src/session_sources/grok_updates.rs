//! Reads `updates.jsonl`, the event stream of a Grok Build 1.x session.

use super::message;
use anyhow::Result;
use kiss_agent::AgentMessage;
use serde_json::Value;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;

/// The message that the next text chunk can continue.
#[derive(PartialEq)]
enum Open {
    None,
    User { prompt: Option<u64> },
    Assistant,
}

/// Joins the text chunks into messages and drops the turns that `/rewind`
/// removed, as Grok's own replay does.
pub(super) fn messages(path: &Path) -> Result<Vec<AgentMessage>> {
    let mut turns: Vec<(&str, String)> = Vec::new();
    // Where each prompt starts in `turns`. A rewind names a prompt by index.
    let mut prompts: Vec<usize> = Vec::new();
    let mut numbered = false;
    let mut open = Open::None;
    for line in BufReader::new(File::open(path)?).lines() {
        let Ok(event) = serde_json::from_str::<Value>(&line?) else {
            continue;
        };
        // The oldest sessions save the parameters without an envelope.
        let update = &event.get("params").unwrap_or(&event)["update"];
        let content = &update["content"];
        let text = content["text"].as_str().unwrap_or_default();
        let meta = &update["_meta"];
        match update["sessionUpdate"].as_str() {
            Some("rewind_marker") => {
                if let Some(target) = update["target_prompt_index"].as_u64()
                    && let Some(&start) = prompts.get(target as usize)
                {
                    turns.truncate(start);
                    prompts.truncate(target as usize);
                }
                open = Open::None;
            }
            // Skip `!` shell commands and turns that Grok itself started.
            Some("user_message_chunk")
                if meta["hostTurn"] != true && content["_meta"]["bash_command"].is_null() =>
            {
                let prompt = meta["promptIndex"].as_u64();
                numbered |= prompt.is_some();
                let run = Open::User { prompt };
                if open != run {
                    // After the first number, a chunk without one was typed
                    // during a turn and does not count as a prompt.
                    if prompt.is_some() || !numbered {
                        prompts.push(turns.len());
                    }
                    turns.push(("user", String::new()));
                    open = run;
                }
                if let Some((_, message)) = turns.last_mut() {
                    message.push_str(text);
                }
            }
            Some("agent_message_chunk") => {
                if open != Open::Assistant {
                    turns.push(("assistant", String::new()));
                    open = Open::Assistant;
                }
                if let Some((_, message)) = turns.last_mut() {
                    message.push_str(text);
                }
            }
            // Thinking can come between two chunks of one answer.
            Some("agent_thought_chunk") if open == Open::Assistant => {}
            _ => open = Open::None,
        }
    }
    Ok(turns
        .into_iter()
        .filter_map(|(role, text)| message(role, text, "grok-build"))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn import(updates: &str) -> Vec<String> {
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), updates).unwrap();
        messages(file.path())
            .unwrap()
            .iter()
            .map(|message| match message {
                AgentMessage::User(user) => format!("user: {}", user.content.as_text()),
                AgentMessage::Assistant(answer) => format!("assistant: {}", answer.text()),
                _ => panic!("an import has only user and assistant messages"),
            })
            .collect()
    }

    /// Lines that Grok 1.0.121 wrote, with short IDs and fewer usage fields.
    #[test]
    fn a_session_from_grok_1_0_121_imports() {
        let updates = r#"{"timestamp":1798486186,"timestamp_us":1798486186534347,"method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"user_message_chunk","content":{"type":"text","text":"first question"},"_meta":{"modelId":"mock","promptIndex":0}},"_meta":{"eventId":"s-2","agentTimestampMs":1798486186497}}}
{"timestamp":1798486186,"timestamp_us":1798486186578267,"method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"ANSWER to turn: ONE"}},"_meta":{"totalTokens":1275,"requestTrimmedTokens":0,"eventId":"s-7","agentTimestampMs":1798486186567,"promptId":"p"}}}
{"timestamp":1798486186,"timestamp_us":1798486186618713,"method":"_x.ai/session/update","params":{"sessionId":"s","update":{"sessionUpdate":"turn_completed","prompt_id":"p","stop_reason":"end_turn","usage":{"inputTokens":5,"outputTokens":5}}}}
{"timestamp":1798486186,"timestamp_us":1798486186850530,"method":"_x.ai/session/update","params":{"sessionId":"s","update":{"sessionUpdate":"background_tasks","tasks":[]},"_meta":{"eventId":"s-2","agentTimestampMs":1798486186830}}}
{"timestamp":1798486186,"timestamp_us":1798486186895233,"method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"user_message_chunk","content":{"type":"text","text":"second question"},"_meta":{"modelId":"mock","promptIndex":1}},"_meta":{"eventId":"s-4","agentTimestampMs":1798486186879}}}
{"timestamp":1798486186,"timestamp_us":1798486186923467,"method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"ANSWER to turn: TWO"}},"_meta":{"totalTokens":1285,"requestTrimmedTokens":0,"eventId":"s-9","agentTimestampMs":1798486186914,"promptId":"q"}}}"#;
        assert_eq!(
            import(updates),
            [
                "user: first question",
                "assistant: ANSWER to turn: ONE",
                "user: second question",
                "assistant: ANSWER to turn: TWO",
            ]
        );
    }

    #[test]
    fn a_message_typed_during_a_turn_is_kept_but_is_not_a_prompt() {
        // Lines without an envelope, one of them damaged.
        let updates = r#"{"update":{"sessionUpdate":"user_message_chunk","content":{"type":"text","text":"one"},"_meta":{"promptIndex":0}}}
{"update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"working"}}}
{"update":{"sessionUpdate":"user_message_chunk","content":{"type":"text","text":"also this"}}}
{"update":{"sessionUpdate":"user_message_chunk","content":{"type":"text","text":"a turn of Grok"},"_meta":{"hostTurn":true}}}
{"update":
{"update":{"sessionUpdate":"user_message_chunk","content":{"type":"text","text":"two"},"_meta":{"promptIndex":1}}}
"#;
        let rewind = |target: u64| {
            let marker = json!({"method": "_x.ai/session/update", "params": {"update": {
                "sessionUpdate": "rewind_marker", "target_prompt_index": target}}});
            import(&format!("{updates}{marker}"))
        };
        let kept = ["user: one", "assistant: working", "user: also this"];
        assert_eq!(rewind(1), kept);
        // Grok keeps all turns when the marker names no prompt.
        assert_eq!(rewind(9), [&kept[..], &["user: two"]].concat());
        assert!(rewind(0).is_empty());
    }

    #[test]
    fn chunks_join_and_a_rewind_drops_the_later_turns() {
        let user = |text: &str, prompt: u64| {
            json!({"method": "session/update", "params": {"update": {
                "sessionUpdate": "user_message_chunk",
                "content": {"type": "text", "text": text}, "_meta": {"promptIndex": prompt}}}})
        };
        let update = |kind: &str, text: &str| {
            json!({"method": "session/update", "params": {"update": {
                "sessionUpdate": kind, "content": {"type": "text", "text": text}}}})
        };
        let events = [
            user("first ", 0),
            user("prompt", 0),
            update("agent_message_chunk", "one "),
            update("agent_thought_chunk", "hidden"),
            update("agent_message_chunk", "answer"),
            update("tool_call", ""),
            update("agent_message_chunk", "done"),
            user("dropped", 1),
            update("agent_message_chunk", "dropped too"),
            json!({"method": "_x.ai/session/update", "params": {"update": {
                "sessionUpdate": "rewind_marker", "target_prompt_index": 1}}}),
            json!({"method": "session/update", "params": {"update": {
                "sessionUpdate": "user_message_chunk", "content": {"type": "text", "text": "! ls",
                "_meta": {"bash_command": "ls"}}}}}),
            user("second prompt", 1),
            update("agent_message_chunk", "last"),
        ];
        assert_eq!(
            import(&events.map(|event| event.to_string()).join("\n")),
            [
                "user: first prompt",
                "assistant: one answer",
                "assistant: done",
                "user: second prompt",
                "assistant: last",
            ]
        );
    }
}
