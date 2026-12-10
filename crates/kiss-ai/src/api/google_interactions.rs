//! Google Interactions API on the Google AI Ultra plan, as in Pi v1.9.0:
//! `POST <baseUrl>/interactions:createPerUserQuota` with the OAuth access
//! token as a bearer token.
//!
//! Stateless use only: every request sends `store: false` and the whole
//! conversation as typed steps (`user_input`, `thought`, `function_call`,
//! `function_result`, `model_output`). The response is an SSE stream of step
//! events (`step.start`, `step.delta`, `step.stop`) closed by
//! `interaction.completed`.

use super::{PartialBuilder, apply_provider_headers};
use crate::event::EventSink;
use crate::model::Model;
use crate::sse::{SseEvent, SseParser};
use crate::stream::{StreamOptions, ToolChoice, http_client};
use crate::types::{ContentBlock, Context, Message, StopReason, UserContent};
use futures::StreamExt;
use serde_json::{Value, json};
use std::collections::HashMap;

/// Signature value Google documents for replaying function calls the model
/// did not sign.
const SKIP_THOUGHT_SIGNATURE: &str = "skip_thought_signature_validator";

pub async fn stream(model: &Model, context: &Context, options: &StreamOptions, sink: EventSink) {
    let mut builder = PartialBuilder::new(model, sink);
    let Some(credential) = options.credential.as_ref() else {
        builder.fail(
            format!(
                "no sign-in for provider {}. Run `kiss login {}` or `/login {}`",
                model.provider, model.provider, model.provider
            ),
            false,
            model,
        );
        return;
    };
    let url = format!(
        "{}/interactions:createPerUserQuota",
        model.base_url.trim_end_matches('/')
    );
    let mut request = http_client()
        .post(&url)
        .header("accept", "text/event-stream")
        .header("content-type", "application/json")
        .bearer_auth(credential.value())
        .json(&build_request(model, context, options));
    for (name, value) in &model.headers {
        request = request.header(name, value);
    }
    request = apply_provider_headers(request, model, context, options);

    let response = tokio::select! {
        response = request.send() => response,
        _ = options.cancel.cancelled() => { builder.fail("Request aborted", true, model); return; }
    };
    let response = match response {
        Ok(response) => response,
        Err(error) => {
            builder.fail(
                format!("request failed: {}", super::with_causes(&error)),
                false,
                model,
            );
            return;
        }
    };
    if !response.status().is_success() {
        let status = response.status().as_u16();
        let retry_after = response
            .headers()
            .get("retry-after")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.trim().parse::<f64>().ok())
            .filter(|value| value.is_finite() && *value >= 0.0)
            .map(|value| value.ceil() as u64);
        let body = response.text().await.unwrap_or_default();
        builder.fail(
            classify_error(status, retry_after, &body, &model.id),
            false,
            model,
        );
        return;
    }

    let mut parser = SseParser::new();
    let mut events: Vec<SseEvent> = Vec::new();
    let mut body = response.bytes_stream();
    let mut steps = StepState::default();
    builder.start();
    let mut finished = false;
    while !finished {
        let chunk = tokio::select! {
            chunk = body.next() => chunk,
            _ = options.cancel.cancelled() => { builder.fail("Request aborted", true, model); return; }
        };
        match chunk {
            Some(Ok(bytes)) => parser.feed(&bytes, &mut events),
            Some(Err(error)) => {
                builder.fail(
                    super::stream_error(super::with_causes(&error)),
                    false,
                    model,
                );
                return;
            }
            None => {
                parser.finish(&mut events);
                finished = true;
            }
        }
        for event in events.drain(..) {
            if let Err(message) = steps.handle(&event.data, &mut builder) {
                builder.fail(message, false, model);
                return;
            }
        }
        finished |= steps.status.is_some();
    }

    // A stream that closes before interaction.completed is an interrupted
    // turn, not a short answer.
    let Some(status) = steps.status.take() else {
        builder.fail(
            super::stream_error("Google ended the response before interaction.completed"),
            false,
            model,
        );
        return;
    };
    builder.message.raw_stop_reason = Some(status.clone());
    let stop = match status.as_str() {
        "completed" => StopReason::Stop,
        "requires_action" => StopReason::ToolUse,
        "incomplete" => StopReason::Length,
        other => {
            builder.fail(
                format!("Google ended the interaction with status {other}"),
                false,
                model,
            );
            return;
        }
    };
    builder.finish(stop, model);
}

/// Builds the assistant message from step events.
#[derive(Default)]
struct StepState {
    /// Final interaction status, set by `interaction.completed`.
    status: Option<String>,
    /// Content index of each open step, keyed by the step index on the wire.
    blocks: HashMap<u64, usize>,
}

impl StepState {
    fn handle(&mut self, data: &str, builder: &mut PartialBuilder) -> Result<(), String> {
        // Google sends `[DONE]` after `interaction.completed`.
        let Ok(event) = serde_json::from_str::<Value>(data) else {
            return Ok(());
        };
        let index = event["index"].as_u64().unwrap_or(0);
        match event["event_type"].as_str().unwrap_or_default() {
            "step.start" => {
                let step = &event["step"];
                let block = match step["type"].as_str().unwrap_or_default() {
                    "thought" => {
                        let idx = builder.begin_thinking();
                        if let Some(signature) = step["signature"].as_str() {
                            builder.set_thinking_signature(idx, signature.to_string());
                        }
                        idx
                    }
                    "model_output" => builder.begin_text(),
                    "function_call" => builder.begin_tool_call(
                        step["id"].as_str().unwrap_or_default().to_string(),
                        step["name"].as_str().unwrap_or_default().to_string(),
                    ),
                    // Server-side tool steps (code execution, URL context,
                    // search) are not requested and not shown.
                    _ => return Ok(()),
                };
                self.blocks.insert(index, block);
            }
            "step.delta" => {
                let Some(&idx) = self.blocks.get(&index) else {
                    return Ok(());
                };
                let delta = &event["delta"];
                match (
                    delta["type"].as_str().unwrap_or_default(),
                    builder.message.content.get(idx),
                ) {
                    ("text", Some(ContentBlock::Text { .. })) => {
                        builder.append_text(idx, delta["text"].as_str().unwrap_or_default());
                    }
                    ("thought_summary", Some(ContentBlock::Thinking { .. })) => {
                        if let Some(text) = delta["content"]["text"]
                            .as_str()
                            .filter(|text| !text.is_empty())
                        {
                            builder.append_thinking(idx, text);
                        }
                    }
                    (
                        "thought_signature",
                        Some(ContentBlock::Thinking {
                            thinking_signature, ..
                        }),
                    ) => {
                        let signature = format!(
                            "{}{}",
                            thinking_signature.as_deref().unwrap_or_default(),
                            delta["signature"].as_str().unwrap_or_default()
                        );
                        builder.set_thinking_signature(idx, signature);
                    }
                    ("arguments_delta", Some(ContentBlock::ToolCall(_))) => {
                        if let Some(arguments) = delta["arguments"].as_str() {
                            builder.append_tool_args(idx, arguments);
                        }
                    }
                    _ => {}
                }
            }
            "step.stop" => {
                let Some(idx) = self.blocks.remove(&index) else {
                    return Ok(());
                };
                match builder.message.content.get(idx) {
                    Some(ContentBlock::Text { .. }) => builder.end_text(idx),
                    Some(ContentBlock::Thinking { .. }) => builder.end_thinking(idx),
                    Some(ContentBlock::ToolCall(_)) => builder.end_tool_call(idx, None),
                    _ => {}
                }
            }
            "interaction.completed" => {
                let interaction = &event["interaction"];
                if let Some(id) = interaction["id"].as_str() {
                    builder.message.response_id.get_or_insert_with(|| id.into());
                }
                let usage = &interaction["usage"];
                if usage.is_object() {
                    let count = |name: &str| usage[name].as_u64().unwrap_or(0);
                    let cached = count("total_cached_tokens");
                    let thought = count("total_thought_tokens");
                    let message = &mut builder.message.usage;
                    message.input = count("total_input_tokens").saturating_sub(cached);
                    message.cache_read = cached;
                    message.cache_read_available = usage.get("total_cached_tokens").is_some();
                    message.output = count("total_output_tokens") + thought;
                    message.reasoning = (thought > 0).then_some(thought);
                    message.total_tokens = count("total_tokens");
                }
                self.status = Some(
                    interaction["status"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string(),
                );
            }
            "error" => {
                return Err(event["error"]["message"]
                    .as_str()
                    .unwrap_or("Google stream error")
                    .to_string());
            }
            _ => {}
        }
        Ok(())
    }
}

fn build_request(model: &Model, context: &Context, options: &StreamOptions) -> Value {
    let mut generation_config = json!({
        "max_output_tokens": super::request_max_tokens(model, context, options),
    });
    if model.reasoning {
        // Gemini 4 models cannot turn thinking off; clamping picks the
        // nearest supported level.
        let level = model.map_thinking_level(options.reasoning);
        if level != crate::ThinkingLevel::Off {
            generation_config["thinking_level"] = json!(level.as_str());
            generation_config["thinking_summaries"] = json!("auto");
        }
    }
    if !context.tools.is_empty()
        && let Some(choice) = &options.tool_choice
    {
        generation_config["tool_choice"] = json!(match choice {
            ToolChoice::Auto => "auto",
            ToolChoice::None => "none",
            ToolChoice::Required | ToolChoice::Function(_) => "any",
        });
    }
    let mut body = json!({
        "model": model.id,
        "store": false,
        "stream": true,
        "generation_config": generation_config,
        "input": convert_messages(&context.messages),
    });
    if let Some(system) = context.system_prompt.as_deref().filter(|s| !s.is_empty()) {
        body["system_instruction"] = json!(system);
    }
    if !context.tools.is_empty() {
        body["tools"] = context
            .tools
            .iter()
            .map(|tool| {
                json!({
                    "type": "function",
                    "name": tool.name,
                    "description": tool.description,
                    "parameters": tool.parameters,
                })
            })
            .collect();
    }
    body
}

fn content_value(block: &ContentBlock) -> Option<Value> {
    match block {
        ContentBlock::Text { text, .. } => Some(json!({"type": "text", "text": text})),
        ContentBlock::Image { data, mime_type } => {
            Some(json!({"type": "image", "mime_type": mime_type, "data": data}))
        }
        _ => None,
    }
}

/// Convert the transcript to Interactions steps. Thinking from other models
/// is already dropped (`drop_foreign_thinking`), so a signed thought step is
/// only replayed for the model that wrote it.
fn convert_messages(messages: &[Message]) -> Vec<Value> {
    let mut steps: Vec<Value> = Vec::new();
    for message in messages {
        match message {
            Message::User(user) => {
                let content: Vec<Value> = match &user.content {
                    UserContent::Text(text) => vec![json!({"type": "text", "text": text})],
                    UserContent::Blocks(blocks) => {
                        blocks.iter().filter_map(content_value).collect()
                    }
                };
                if !content.is_empty() {
                    steps.push(json!({"type": "user_input", "content": content}));
                }
            }
            Message::Assistant(assistant) => {
                let mut signed = false;
                for block in &assistant.content {
                    match block {
                        ContentBlock::Thinking {
                            thinking,
                            thinking_signature,
                            ..
                        } => {
                            let mut step = json!({"type": "thought"});
                            if let Some(signature) = thinking_signature {
                                step["signature"] = json!(signature);
                                signed = true;
                            }
                            if !thinking.trim().is_empty() {
                                step["summary"] = json!([{"type": "text", "text": thinking}]);
                            }
                            steps.push(step);
                        }
                        ContentBlock::Text { text, .. } if !text.is_empty() => {
                            let part = json!({"type": "text", "text": text});
                            match steps.last_mut() {
                                Some(last) if last["type"] == "model_output" => {
                                    if let Some(content) = last["content"].as_array_mut() {
                                        content.push(part);
                                    }
                                }
                                _ => steps.push(json!({"type": "model_output", "content": [part]})),
                            }
                        }
                        ContentBlock::ToolCall(call) => {
                            // Gemini rejects function calls of the current
                            // turn without a signed thought step before them,
                            // for example after a switch from another model.
                            if !signed {
                                steps.push(json!({
                                    "type": "thought",
                                    "signature": SKIP_THOUGHT_SIGNATURE,
                                }));
                                signed = true;
                            }
                            steps.push(json!({
                                "type": "function_call",
                                "id": call.id,
                                "name": call.name,
                                "arguments": call.arguments,
                            }));
                        }
                        _ => {}
                    }
                }
            }
            Message::ToolResult(result) => {
                let text = result
                    .content
                    .iter()
                    .filter_map(|block| match block {
                        ContentBlock::Text { text, .. } => Some(text.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                let images: Vec<Value> = result
                    .content
                    .iter()
                    .filter(|block| matches!(block, ContentBlock::Image { .. }))
                    .filter_map(content_value)
                    .collect();
                let output = if images.is_empty() {
                    json!(text)
                } else {
                    let mut parts = Vec::new();
                    if !text.is_empty() {
                        parts.push(json!({"type": "text", "text": text}));
                    }
                    parts.extend(images);
                    Value::Array(parts)
                };
                let mut step = json!({
                    "type": "function_result",
                    "call_id": result.tool_call_id,
                    "name": result.tool_name,
                    "result": output,
                });
                if result.is_error {
                    step["is_error"] = json!(true);
                }
                steps.push(step);
            }
        }
    }
    steps
}

/// Google's sign-up guide for the plan.
const GUIDE_URL: &str = "https://ai.dev/connect";
const UPGRADE_URL: &str = "https://ai.dev/ultra";
const SIGN_IN_AGAIN: &str =
    "Run `kiss login google-ai-ultra` or `/login google-ai-ultra` to sign in again.";
/// Google sends a short default Retry-After (such as 30 s) when it has no
/// reset time; only longer values are a reset.
const MIN_RESET_SECONDS: u64 = 300;

/// Message markers that session retry treats as final (see
/// `kiss_coding::session_runner::is_transient`).
pub const ALLOWANCE_MARKER: &str = "Monthly Google AI Ultra allowance reached";
pub const NOT_ON_PLAN_MARKER: &str = "is not available on the Google AI Ultra plan";

struct ErrorBody {
    message: String,
    /// `ErrorInfo.reason`, such as `ACCESS_TOKEN_SCOPE_INSUFFICIENT`.
    reason: Option<String>,
    /// The `QuotaFailure` violation: the allowance one when present.
    quota: Option<(bool, Option<f64>)>,
}

/// Read the message, `ErrorInfo.reason`, and quota violation from a JSON
/// object, a JSON array of `google.rpc.Status`, or an SSE `error` frame.
fn parse_error_body(body: &str) -> ErrorBody {
    let trimmed = body.trim();
    let json_text = if trimmed.starts_with(['{', '[']) {
        Some(trimmed)
    } else {
        trimmed
            .lines()
            .find_map(|line| line.strip_prefix("data:"))
            .map(str::trim)
    };
    let parsed = json_text.and_then(|text| serde_json::from_str::<Value>(text).ok());
    let first = match parsed {
        Some(Value::Array(items)) => items.into_iter().next(),
        other => other,
    };
    let error = first.as_ref().map(|value| &value["error"]);
    let Some(message) = error.and_then(|error| error["message"].as_str()) else {
        return ErrorBody {
            message: trimmed.into(),
            reason: None,
            quota: None,
        };
    };
    let details = error
        .and_then(|error| error["details"].as_array())
        .cloned()
        .unwrap_or_default();
    let detail = |kind: &str| {
        details
            .iter()
            .find(|detail| detail["@type"].as_str().unwrap_or_default().ends_with(kind))
    };
    let reason = detail("google.rpc.ErrorInfo")
        .and_then(|info| info["reason"].as_str())
        .map(str::to_string);
    let violations = detail("google.rpc.QuotaFailure")
        .and_then(|failure| failure["violations"].as_array())
        .cloned()
        .unwrap_or_default();
    let is_allowance = |violation: &Value| {
        violation["quotaId"].as_str().is_some_and(|id| {
            ["Month", "Per30Days", "Week", "PerDay"]
                .iter()
                .any(|part| id.contains(part))
        })
    };
    let violation = violations
        .iter()
        .find(|violation| is_allowance(violation))
        .or(violations.first());
    // `quotaValue` is an int64, which JSON carries as a string.
    let limit = violation.and_then(|violation| match &violation["quotaValue"] {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    });
    ErrorBody {
        message: message.into(),
        reason,
        quota: violation.map(|violation| (is_allowance(violation), limit)),
    }
}

/// "12d 4h", "5h 18m", or "7m", rounded up to whole minutes.
fn format_duration(seconds: u64) -> String {
    let minutes = seconds.div_ceil(60);
    let (days, hours, minutes) = (minutes / 1440, minutes % 1440 / 60, minutes % 60);
    if days > 0 {
        format!("{days}d {hours}h")
    } else if hours > 0 {
        format!("{hours}h {minutes}m")
    } else {
        format!("{minutes}m")
    }
}

fn not_on_plan(model_id: &str) -> String {
    format!("{model_id} {NOT_ON_PLAN_MARKER}. Choose another model with /model.")
}

/// Google's message plus a hint where Google's text does not say what to do.
/// A per-minute 429 stays retryable; the monthly allowance (one pool for all
/// plan models) and a model outside the plan carry a marker that stops
/// session retry. The classifier follows Google's partner docs, as Pi does.
fn classify_error(status: u16, retry_after: Option<u64>, body: &str, model_id: &str) -> String {
    let error = parse_error_body(body);
    let text = &error.message;
    let reset = retry_after.filter(|seconds| *seconds >= MIN_RESET_SECONDS);
    let hint = if status == 429 {
        static ALLOWANCE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
            regex::Regex::new(r"(?i)reached (?:your monthly|today's) .*?(?:allowance|limit)")
                .unwrap()
        });
        static SANITIZED: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
            regex::Regex::new(r"(?i)rate limit exceeded(?: for model \S+)? \((?:limit: (\d+) )?(?:tokens|requests|usage|allowance) per (?:month|day)\)").unwrap()
        });
        let allowance_message = ALLOWANCE.is_match(text);
        let sanitized = SANITIZED.captures(text);
        // A tier-upgrade text with no retry time is Google's zero-limit
        // answer for a model or feature outside the plan.
        let upgrade_only = text.contains("Please upgrade your tier")
            && !text.contains("Please retry in")
            && retry_after.is_none();
        let zero_limit = error.quota.is_some_and(|(_, limit)| limit == Some(0.0));
        if sanitized
            .as_ref()
            .and_then(|captures| captures.get(1))
            .is_some_and(|limit| limit.as_str() == "0")
            || (!allowance_message && (zero_limit || upgrade_only))
        {
            Some(not_on_plan(model_id))
        } else if allowance_message
            || sanitized.is_some()
            || error.quota.is_some_and(|(allowance, _)| allowance)
            || reset.is_some()
        {
            let resets_in = reset.map(format_duration);
            let learn_more = format!("Learn more: {GUIDE_URL}");
            Some(if allowance_message {
                match resets_in {
                    Some(time) => format!("Resets in {time}. {learn_more}"),
                    None => learn_more,
                }
            } else {
                let resets = resets_in
                    .map(|time| format!(" (resets in {time})"))
                    .unwrap_or_default();
                format!(
                    "{ALLOWANCE_MARKER}{resets}. Use a Gemini API key (`kiss login google`) until then. {learn_more}"
                )
            })
        } else {
            None
        }
    } else if status == 400
        && regex::Regex::new(
            r"(?i)not supported for per-user quota|(?:isn't|aren't) supported for this request",
        )
        .unwrap()
        .is_match(text)
    {
        Some(not_on_plan(model_id))
    } else if status == 401
        || status == 403
            && (error.reason.as_deref() == Some("ACCESS_TOKEN_SCOPE_INSUFFICIENT")
                || text
                    .to_ascii_lowercase()
                    .contains("insufficient authentication scopes"))
    {
        Some(SIGN_IN_AGAIN.into())
    } else if status == 403
        && (error.reason.as_deref() == Some("SERVICE_DISABLED")
            || text
                .to_ascii_lowercase()
                .contains("oauth client is not authorized"))
    {
        Some("Google has turned off the Google AI Ultra plan for this sign-in client. Use a Gemini API key (`kiss login google`) meanwhile.".into())
    } else if matches!(status, 402 | 403) {
        Some(format!(
            "Your Google account does not have an eligible Google AI Ultra plan. Upgrade at {UPGRADE_URL}, or use a Gemini API key (`kiss login google`)."
        ))
    } else {
        None
    };
    // Account failover reads the reset from ` (retry-after: Ns)`, as in
    // `http_error`.
    let retry = match retry_after {
        Some(seconds) if status == 429 => format!(" (retry-after: {seconds}s)"),
        _ => String::new(),
    };
    let message = [crate::truncate_err(text), hint.unwrap_or_default()]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    format!("HTTP {status}: {message}{retry}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{AssistantMessage, ToolCall, ToolResultMessage, UserMessage};

    fn model() -> Model {
        crate::registry::Registry::from_builtin()
            .resolve("google-ai-ultra/gemini-4-hydrogen", None)
            .expect("catalog has gemini-4-hydrogen on google-ai-ultra")
            .0
    }

    fn frame(data: Value) -> String {
        format!(
            "event: {}\ndata: {data}\n\n",
            data["event_type"].as_str().unwrap()
        )
    }

    #[test]
    fn steps_become_one_message_with_usage() {
        let frames = [
            json!({"event_type": "step.start", "index": 0, "step": {"type": "thought"}}),
            json!({"event_type": "step.delta", "index": 0, "delta": {"type": "thought_summary", "content": {"type": "text", "text": "Need the file."}}}),
            json!({"event_type": "step.delta", "index": 0, "delta": {"type": "thought_signature", "signature": "c2"}}),
            json!({"event_type": "step.delta", "index": 0, "delta": {"type": "thought_signature", "signature": "ln"}}),
            json!({"event_type": "step.stop", "index": 0}),
            json!({"event_type": "step.start", "index": 1, "step": {"type": "model_output"}}),
            json!({"event_type": "step.delta", "index": 1, "delta": {"type": "text", "text": "Reading it."}}),
            json!({"event_type": "step.stop", "index": 1}),
            json!({"event_type": "step.start", "index": 2, "step": {"type": "function_call", "id": "call_1", "name": "read_file", "arguments": {}}}),
            json!({"event_type": "step.delta", "index": 2, "delta": {"type": "arguments_delta", "arguments": "{\"path\":"}}),
            json!({"event_type": "step.delta", "index": 2, "delta": {"type": "arguments_delta", "arguments": "\"a.py\"}"}}),
            json!({"event_type": "step.stop", "index": 2}),
            json!({"event_type": "interaction.completed", "interaction": {"status": "requires_action", "usage": {
                "total_tokens": 184, "total_input_tokens": 114, "total_cached_tokens": 10,
                "total_output_tokens": 26, "total_thought_tokens": 44,
            }}}),
        ];
        let mut state = StepState::default();
        let (sink, _events) = crate::EventStream::channel();
        let mut builder = PartialBuilder::new(&model(), sink);
        for event in frames {
            let mut parsed = Vec::new();
            let mut parser = SseParser::new();
            parser.feed(frame(event).as_bytes(), &mut parsed);
            for event in parsed {
                state.handle(&event.data, &mut builder).unwrap();
            }
        }
        assert_eq!(state.status.as_deref(), Some("requires_action"));
        assert_eq!(
            builder.message.content,
            vec![
                ContentBlock::Thinking {
                    thinking: "Need the file.".into(),
                    thinking_signature: Some("c2ln".into()),
                    redacted: false,
                },
                ContentBlock::Text {
                    text: "Reading it.".into(),
                    text_signature: None,
                },
                ContentBlock::ToolCall(ToolCall {
                    id: "call_1".into(),
                    name: "read_file".into(),
                    arguments: json!({"path": "a.py"}),
                    thought_signature: None,
                    arguments_error: None,
                }),
            ]
        );
        let usage = &builder.message.usage;
        assert_eq!(
            (
                usage.input,
                usage.cache_read,
                usage.output,
                usage.reasoning,
                usage.total_tokens
            ),
            (104, 10, 70, Some(44), 184)
        );
    }

    /// Serve one HTTP answer and return the request head it got.
    async fn serve_once(
        status: &'static str,
        headers: &'static str,
        body: String,
    ) -> (String, tokio::sync::oneshot::Receiver<String>) {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}/v1beta", listener.local_addr().unwrap());
        let (tx, rx) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut buffer = [0_u8; 16384];
            loop {
                let read = socket.read(&mut buffer).await.unwrap();
                request.extend_from_slice(&buffer[..read]);
                let text = String::from_utf8_lossy(&request);
                if let Some(end) = text.find("\r\n\r\n") {
                    let length = text[..end]
                        .lines()
                        .find_map(|line| {
                            line.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .map(|value| value.trim().parse::<usize>().unwrap())
                        })
                        .unwrap_or(0);
                    if request.len() >= end + 4 + length {
                        break;
                    }
                }
            }
            let text = String::from_utf8_lossy(&request).to_string();
            let _ = tx.send(text.split("\r\n\r\n").next().unwrap().to_string());
            let response = format!(
                "HTTP/1.1 {status}\r\n{headers}content-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(response.as_bytes()).await.unwrap();
        });
        (base_url, rx)
    }

    async fn run(base_url: String) -> crate::AssistantMessage {
        let mut model = model();
        model.base_url = base_url;
        let context = Context {
            messages: history(false)[..1].to_vec(),
            ..Default::default()
        };
        let options = StreamOptions {
            credential: Some(crate::ResolvedCredential::bearer("ya29.token")),
            ..Default::default()
        };
        crate::stream::stream_simple(&model, &context, &options)
            .result()
            .await
    }

    #[tokio::test]
    async fn a_turn_posts_to_create_per_user_quota_with_the_bearer_token() {
        let body = [
            json!({"event_type": "step.start", "index": 0, "step": {"type": "model_output"}}),
            json!({"event_type": "step.delta", "index": 0, "delta": {"type": "text", "text": "Hello"}}),
            json!({"event_type": "step.stop", "index": 0}),
            json!({"event_type": "interaction.completed", "interaction": {"status": "completed"}}),
        ]
        .into_iter()
        .map(frame)
        .collect::<String>()
            + "event: done\ndata: [DONE]\n\n";
        let (base_url, head) =
            serve_once("200 OK", "content-type: text/event-stream\r\n", body).await;
        let message = run(base_url).await;
        assert_eq!(
            message.stop_reason,
            StopReason::Stop,
            "{:?}",
            message.error_message
        );
        assert_eq!(
            message.content,
            vec![ContentBlock::Text {
                text: "Hello".into(),
                text_signature: None,
            }]
        );
        let head = head.await.unwrap();
        assert!(
            head.starts_with("POST /v1beta/interactions:createPerUserQuota HTTP/1.1"),
            "{head}"
        );
        assert!(
            head.to_ascii_lowercase()
                .contains("authorization: bearer ya29.token"),
            "{head}"
        );
    }

    #[tokio::test]
    async fn an_http_error_goes_through_the_classifier() {
        let (base_url, _) = serve_once(
            "429 Too Many Requests",
            "content-type: application/json\r\n",
            r#"{"error":{"message":"rate limit exceeded (tokens per month)"}}"#.into(),
        )
        .await;
        let message = run(base_url).await;
        assert_eq!(message.stop_reason, StopReason::Error);
        assert!(
            message
                .error_message
                .as_deref()
                .unwrap()
                .contains(ALLOWANCE_MARKER),
            "{:?}",
            message.error_message
        );
    }

    #[tokio::test]
    async fn a_stream_that_ends_before_interaction_completed_fails() {
        let body = [
            json!({"event_type": "step.start", "index": 0, "step": {"type": "model_output"}}),
            json!({"event_type": "step.delta", "index": 0, "delta": {"type": "text", "text": "Partial"}}),
        ]
        .into_iter()
        .map(frame)
        .collect::<String>();
        let (base_url, _) = serve_once("200 OK", "content-type: text/event-stream\r\n", body).await;
        let message = run(base_url).await;
        assert_eq!(message.stop_reason, StopReason::Error);
        let error = message.error_message.unwrap();
        assert!(
            error.starts_with("stream error:") && error.contains("interaction.completed"),
            "{error}"
        );
    }

    fn history(thinking: bool) -> Vec<Message> {
        let mut content = Vec::new();
        if thinking {
            content.push(ContentBlock::Thinking {
                thinking: "Read the file first.".into(),
                thinking_signature: Some("c2lnbmF0dXJl".into()),
                redacted: false,
            });
        }
        content.push(ContentBlock::ToolCall(ToolCall {
            id: "call_1".into(),
            name: "read_file".into(),
            arguments: json!({"path": "a.py"}),
            thought_signature: None,
            arguments_error: None,
        }));
        vec![
            Message::User(UserMessage {
                content: UserContent::Text("Read a.py".into()),
                timestamp: 0,
            }),
            Message::Assistant(AssistantMessage {
                content,
                ..AssistantMessage::empty(
                    "google-interactions",
                    "google-ai-ultra",
                    "gemini-4-hydrogen",
                )
            }),
            Message::ToolResult(ToolResultMessage {
                tool_call_id: "call_1".into(),
                tool_name: "read_file".into(),
                content: vec![ContentBlock::Text {
                    text: "x = 1".into(),
                    text_signature: None,
                }],
                details: None,
                usage: None,
                is_error: false,
                timestamp: 0,
            }),
        ]
    }

    #[test]
    fn replays_the_signed_thought_before_its_function_call() {
        let steps = convert_messages(&history(true));
        assert_eq!(
            steps[1..3],
            [
                json!({"type": "thought", "signature": "c2lnbmF0dXJl", "summary": [{"type": "text", "text": "Read the file first."}]}),
                json!({"type": "function_call", "id": "call_1", "name": "read_file", "arguments": {"path": "a.py"}}),
            ]
        );
        assert_eq!(
            steps[3],
            json!({"type": "function_result", "call_id": "call_1", "name": "read_file", "result": "x = 1"})
        );
    }

    #[test]
    fn unsigned_function_calls_get_googles_skip_sentinel() {
        let steps = convert_messages(&history(false));
        assert_eq!(
            steps[1],
            json!({"type": "thought", "signature": SKIP_THOUGHT_SIGNATURE})
        );
    }

    #[test]
    fn request_is_stateless_and_clamps_thinking_to_a_supported_level() {
        let context = Context {
            system_prompt: Some("Be brief.".into()),
            messages: history(false)[..1].to_vec(),
            tools: vec![crate::types::ToolDef {
                name: "read_file".into(),
                description: "Read a file".into(),
                parameters: json!({"type": "object"}),
            }],
            ..Default::default()
        };
        // Gemini 4 rejects "minimal" and cannot turn thinking off.
        for reasoning in [crate::ThinkingLevel::Minimal, crate::ThinkingLevel::Off] {
            let options = StreamOptions {
                reasoning,
                temperature: Some(0.5),
                ..Default::default()
            };
            let body = build_request(&model(), &context, &options);
            assert_eq!(body["store"], false);
            assert_eq!(body["stream"], true);
            assert_eq!(body["model"], "gemini-4-hydrogen");
            assert_eq!(body["system_instruction"], "Be brief.");
            assert_eq!(body["tools"][0]["type"], "function");
            assert_eq!(body["generation_config"]["thinking_level"], "low");
            assert_eq!(body["generation_config"]["thinking_summaries"], "auto");
            assert!(body["generation_config"].get("temperature").is_none());
        }
    }

    #[test]
    fn errors_mark_only_per_minute_limits_as_retryable() {
        let per_minute = classify_error(
            429,
            Some(30),
            r#"{"error":{"message":"Resource exhausted. Please retry in 30s."}}"#,
            "gemini-4-hydrogen",
        );
        assert!(per_minute.starts_with("HTTP 429: Resource exhausted"));
        assert!(!per_minute.contains(ALLOWANCE_MARKER));
        assert!(!per_minute.contains(NOT_ON_PLAN_MARKER));

        let allowance = classify_error(
            429,
            Some(5 * 3600 + 18 * 60),
            r#"{"error":{"message":"You've reached your monthly Google AI Ultra allowance in third-party apps."}}"#,
            "gemini-4-hydrogen",
        );
        assert!(allowance.contains("Resets in 5h 18m."), "{allowance}");

        let sanitized = classify_error(
            429,
            None,
            r#"{"error":{"message":"rate limit exceeded (tokens per month)"}}"#,
            "gemini-4-hydrogen",
        );
        assert!(sanitized.contains(ALLOWANCE_MARKER), "{sanitized}");

        let zero = classify_error(
            429,
            None,
            r#"[{"error":{"message":"Quota exceeded","details":[{"@type":"type.googleapis.com/google.rpc.QuotaFailure","violations":[{"quotaId":"PerMinute","quotaValue":"0"}]}]}}]"#,
            "gemini-3.5-flash-lite",
        );
        assert!(
            zero.contains("gemini-3.5-flash-lite is not available on the Google AI Ultra plan"),
            "{zero}"
        );

        let unauthorized = classify_error(
            401,
            None,
            "data: {\"error\":{\"message\":\"Invalid token\"}}",
            "m",
        );
        assert!(
            unauthorized.contains("Invalid token")
                && unauthorized.contains("kiss login google-ai-ultra")
        );
        let no_plan = classify_error(403, None, r#"{"error":{"message":"Forbidden"}}"#, "m");
        assert!(no_plan.contains("eligible Google AI Ultra plan"));
    }
}
