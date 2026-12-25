//! OpenAI Chat Completions adapter, covering OpenAI-compatible servers
//! (llama.cpp, vLLM, Ollama, Groq, Cerebras, OpenRouter, DeepSeek, ...)
//! through the compat matrix on the model.

use super::{PartialBuilder, apply_provider_headers, provider_base_url, reasoning_effort};
use crate::event::EventSink;
use crate::model::Model;
use crate::sse::{SseEvent, SseParser};
use crate::stream::{StreamOptions, http_client};
use crate::types::{ContentBlock, Context, Message, StopReason, UserContent};
use futures::StreamExt;
use serde_json::{Value, json};

/// Effective compat flags after URL-based auto-detection.
struct Compat {
    developer_role: bool,
    reasoning_effort: bool,
    usage_in_streaming: bool,
    finish_reason: bool,
    reasoning_content_on_assistant: bool,
    thinking_format: Option<String>,
    thinking_token_budget_field: Option<String>,
    max_tokens_field: &'static str,
    vllm_priority: Option<i64>,
    prompt_cache_key: bool,
    non_null_assistant_content: bool,
    tools_with_tool_history: bool,
}

fn detect_compat(model: &Model) -> Compat {
    let url = model.base_url.to_lowercase();
    let is_openai = url.contains("api.openai.com");
    let c = model.compat.clone().unwrap_or_default();
    Compat {
        // The developer role is OpenAI's. Other hosts' chat templates often
        // reject it, and every host accepts system.
        developer_role: c
            .supports_developer_role
            .unwrap_or(is_openai || model.provider == "openai"),
        reasoning_effort: c
            .supports_reasoning_effort
            .unwrap_or(is_openai || url.contains("openrouter")),
        usage_in_streaming: c.supports_usage_in_streaming.unwrap_or(true),
        finish_reason: c.supports_finish_reason.unwrap_or(true),
        reasoning_content_on_assistant: c
            .requires_reasoning_content_on_assistant_messages
            .unwrap_or(false),
        // "ant-ling" is the old name of the DeepSeek toggle that Ant Ling uses.
        thinking_format: c.thinking_format.map(|format| {
            if format == "ant-ling" {
                "deepseek".into()
            } else {
                format
            }
        }),
        thinking_token_budget_field: c.thinking_token_budget_field,
        max_tokens_field: match c.max_tokens_field.as_deref() {
            Some("max_tokens") => "max_tokens",
            Some("max_completion_tokens") => "max_completion_tokens",
            _ if is_openai => "max_completion_tokens",
            _ => "max_tokens",
        },
        vllm_priority: c.vllm_priority,
        prompt_cache_key: match c.prompt_cache_key_mode {
            Some(crate::PromptCacheKeyMode::Enabled) => true,
            Some(crate::PromptCacheKeyMode::Disabled) => false,
            Some(crate::PromptCacheKeyMode::Auto) | None => is_openai,
        },
        non_null_assistant_content: c.requires_non_null_assistant_content.unwrap_or(false),
        tools_with_tool_history: c.requires_tools_with_tool_history.unwrap_or(false),
    }
}

/// Pi's thinking budgets for `thinkingTokenBudgetField` (`xhigh` and `max`
/// at `high`), capped so 1024 tokens of `max_tokens` stay for the answer.
fn thinking_token_budget(level: crate::ThinkingLevel, max_tokens: u64) -> Option<u64> {
    use crate::ThinkingLevel::*;
    let budget: u64 = match level {
        Off => return None,
        Minimal => 1024,
        Low => 2048,
        Medium => 8192,
        High | Xhigh | Max => 16_384,
    };
    let budget = budget.min(max_tokens.saturating_sub(1024));
    (budget > 0).then_some(budget)
}

pub async fn stream(model: &Model, context: &Context, options: &StreamOptions, sink: EventSink) {
    let mut builder = PartialBuilder::new(model, sink);
    if options.fast_mode && model.supports_fast_mode() {
        builder.set_service_tier("priority");
    }
    let Some(credential) = options.credential.as_ref() else {
        builder.fail(
            format!("no API key for provider {}", model.provider),
            false,
            model,
        );
        return;
    };
    let api_key = credential.value().to_string();
    let compat = detect_compat(model);
    let body = build_request(model, context, options, &compat);
    let base_url = if model.provider == "azure" {
        match super::openai_responses::azure_base_url(&model.base_url) {
            Ok(base_url) => base_url,
            Err(error) => {
                builder.fail(format!("{error:#}"), false, model);
                return;
            }
        }
    } else {
        provider_base_url(model, &api_key)
    };
    let url = format!("{}/chat/completions", base_url.trim_end_matches('/'));
    let mut request = http_client()
        .post(&url)
        .header("content-type", "application/json")
        .json(&body);
    // It holds the whole conversation once more, and the answer can take minutes.
    drop(body);
    // Azure Foundry takes an API key in `api-key`; Entra ID tokens use bearer auth.
    request = if model.provider == "azure" && !credential.is_bearer() {
        request.header("api-key", &api_key)
    } else {
        request.bearer_auth(&api_key)
    };
    for (k, v) in &model.headers {
        request = request.header(k, v);
    }
    request = apply_provider_headers(request, model, context, options);

    let response = tokio::select! {
        r = request.send() => r,
        _ = options.cancel.cancelled() => { builder.fail("Request aborted", true, model); return; }
    };
    let response = match response {
        Ok(r) => r,
        Err(e) => {
            builder.fail(
                format!("request failed: {}", super::with_causes(&e)),
                false,
                model,
            );
            return;
        }
    };
    if !response.status().is_success() {
        builder.fail(super::http_error(response).await, false, model);
        return;
    }

    let mut parser = SseParser::new();
    let mut events: Vec<SseEvent> = Vec::new();
    let mut body_stream = response.bytes_stream();
    let mut state = DecodeState {
        openrouter: model.provider == "openrouter" || model.base_url.contains("openrouter.ai"),
        ..Default::default()
    };
    builder.start();

    loop {
        let chunk = tokio::select! {
            c = body_stream.next() => c,
            _ = options.cancel.cancelled() => { builder.fail("Request aborted", true, model); return; }
        };
        match chunk {
            Some(Ok(bytes)) => {
                parser.feed(&bytes, &mut events);
                for event in events.drain(..) {
                    if event.data == "[DONE]" {
                        finish(builder, state, model, compat.finish_reason);
                        return;
                    }
                    if let Err(msg) = handle_chunk(&event.data, &mut builder, &mut state) {
                        builder.fail(msg, false, model);
                        return;
                    }
                }
            }
            Some(Err(e)) => {
                builder.fail(super::stream_error(super::with_causes(&e)), false, model);
                return;
            }
            None => break,
        }
    }
    finish(builder, state, model, compat.finish_reason);
}

#[derive(Default)]
struct DecodeState {
    text_idx: Option<usize>,
    thinking_idx: Option<usize>,
    reasoning_details: Vec<Value>,
    /// GitHub Copilot's latest `reasoning_opaque`, replayed with the text.
    reasoning_opaque: Option<String>,
    /// The field that carried the reasoning text.
    reasoning_field: Option<&'static str>,
    /// Provider tool-call index -> builder content index.
    tool_map: std::collections::HashMap<u64, usize>,
    finish_reason: Option<String>,
    /// OpenRouter reports its billed cost in `usage`.
    openrouter: bool,
    /// OpenRouter's `native_finish_reason`: the upstream provider's own reason.
    native_finish_reason: Option<String>,
}

fn is_reasoning_detail(value: &Value) -> bool {
    let Some(object) = value.as_object() else {
        return false;
    };
    match object.get("type").and_then(Value::as_str) {
        Some("reasoning.text") => object.get("text").is_some_and(Value::is_string),
        Some("reasoning.summary") => object.get("summary").is_some_and(Value::is_string),
        Some("reasoning.encrypted") => object.get("data").is_some_and(Value::is_string),
        _ => false,
    }
}

fn fill_missing_reasoning_fields(
    target: &mut serde_json::Map<String, Value>,
    source: &serde_json::Map<String, Value>,
) {
    for field in ["id", "format", "index"] {
        let missing = target.get(field).is_none_or(|value| {
            value.is_null() || (field == "format" && value.as_str().is_some_and(str::is_empty))
        });
        if missing && let Some(value) = source.get(field) {
            target.insert(field.into(), value.clone());
        }
    }
}

/// A streamed `reasoning_details` entry, or `None` when it is not one.
/// OpenRouter and Bifrost send Claude's final signature as a `reasoning.text`
/// delta without `text`; it becomes an entry with empty text.
fn streamed_reasoning_detail(value: &Value) -> Option<Value> {
    if is_reasoning_detail(value) {
        return Some(value.clone());
    }
    let object = value.as_object()?;
    let signature_only = object.get("type").and_then(Value::as_str) == Some("reasoning.text")
        && object.get("text").is_none_or(Value::is_null)
        && object
            .get("signature")
            .and_then(Value::as_str)
            .is_some_and(|signature| !signature.is_empty());
    signature_only.then(|| {
        let mut object = object.clone();
        object.insert("text".into(), Value::String(String::new()));
        Value::Object(object)
    })
}

fn append_reasoning_detail(details: &mut Vec<Value>, detail: Value) {
    let detail_type = detail["type"].as_str().unwrap_or_default().to_owned();
    // Deltas of one entry share its `index`. Entries with different indexes
    // carry their own signatures and stay apart.
    if let (Some(last), Some(source)) = (details.last_mut(), detail.as_object())
        && last["type"].as_str() == Some(detail_type.as_str())
        && matches!(detail_type.as_str(), "reasoning.text" | "reasoning.summary")
        && match (last.get("index"), source.get("index")) {
            (Some(last_index), Some(index)) => last_index == index,
            _ => true,
        }
    {
        let field = if detail_type == "reasoning.text" {
            "text"
        } else {
            "summary"
        };
        if let Some(target) = last.as_object_mut() {
            let suffix = source
                .get(field)
                .and_then(Value::as_str)
                .unwrap_or_default();
            let mut merged = target
                .get(field)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            merged.push_str(suffix);
            target.insert(field.into(), Value::String(merged));
            if detail_type == "reasoning.text"
                && target
                    .get("signature")
                    .is_none_or(|value| value.is_null() || value.as_str() == Some(""))
                && let Some(signature) = source
                    .get("signature")
                    .filter(|signature| signature.as_str().is_some_and(|s| !s.is_empty()))
            {
                target.insert("signature".into(), signature.clone());
            }
            fill_missing_reasoning_fields(target, source);
            return;
        }
    }
    details.push(detail);
}

fn finish_thinking(builder: &mut PartialBuilder, state: &mut DecodeState) {
    let Some(idx) = state.thinking_idx.take() else {
        return;
    };
    if !state.reasoning_details.is_empty()
        && let Ok(signature) = serde_json::to_string(&state.reasoning_details)
    {
        builder.set_thinking_signature(idx, signature);
    } else if let Some(opaque) = state.reasoning_opaque.take() {
        let signature = json!({"field": state.reasoning_field, "reasoning_opaque": opaque});
        builder.set_thinking_signature(idx, signature.to_string());
    }
    builder.end_thinking(idx);
}

fn parse_reasoning_details(signature: Option<&str>) -> Option<Vec<Value>> {
    let details: Vec<Value> = serde_json::from_str(signature?).ok()?;
    (!details.is_empty() && details.iter().all(is_reasoning_detail)).then_some(details)
}

fn finish(
    mut builder: PartialBuilder,
    mut state: DecodeState,
    model: &Model,
    finish_reason_required: bool,
) {
    if let Some(idx) = state.text_idx {
        builder.end_text(idx);
    }
    finish_thinking(&mut builder, &mut state);
    let mut tool_indexes: Vec<usize> = state.tool_map.values().copied().collect();
    tool_indexes.sort_unstable();
    for idx in tool_indexes {
        builder.end_tool_call(idx, None);
    }
    let has_tools = !state.tool_map.is_empty();
    builder.message.raw_stop_reason = match (&state.finish_reason, &state.native_finish_reason) {
        (Some(reason), Some(native)) if reason != native => Some(format!("{reason}.{native}")),
        (reason, _) => reason.clone(),
    };
    let native_note = state
        .native_finish_reason
        .as_ref()
        .filter(|native| state.finish_reason.as_ref() != Some(*native))
        .map(|native| format!(" (native_finish_reason: {native})"))
        .unwrap_or_default();
    if finish_reason_required && state.finish_reason.is_none() {
        builder.fail(
            super::stream_error("the response ended without a finish_reason"),
            false,
            model,
        );
        return;
    }
    let failure = match state.finish_reason.as_deref() {
        // Mistral reports transient server failures this way.
        Some("error") => Some("error (server error)"),
        Some("network_error") => Some("network_error (network error)"),
        Some("content_filter") => Some("content_filter"),
        _ => None,
    };
    if let Some(failure) = failure {
        builder.fail(
            format!("Provider finish_reason: {failure}{native_note}"),
            false,
            model,
        );
        return;
    }
    // OpenRouter reports Gemini's temporary `MALFORMED_RESPONSE` as an empty
    // `stop` when reasoning has streamed. Other empty stops stay stops, with
    // the native reason kept in `raw_stop_reason`.
    if state.finish_reason.as_deref() == Some("stop")
        && let Some(native) = &state.native_finish_reason
        && native.eq_ignore_ascii_case("malformed_response")
        && !builder.message.content.iter().any(|block| match block {
            ContentBlock::Text { text, .. } => !text.trim().is_empty(),
            ContentBlock::ToolCall(_) => true,
            _ => false,
        })
    {
        builder.fail(
            format!("OpenRouter returned an empty response (native_finish_reason: {native})"),
            false,
            model,
        );
        return;
    }
    let stop = match state.finish_reason.as_deref() {
        Some("length") => StopReason::Length,
        Some("tool_calls") => StopReason::ToolUse,
        Some(_) => StopReason::Stop,
        // Some servers omit finish_reason. Infer from content.
        None if has_tools => StopReason::ToolUse,
        None => StopReason::Stop,
    };
    builder.finish(stop, model);
}

fn handle_chunk(
    data: &str,
    builder: &mut PartialBuilder,
    state: &mut DecodeState,
) -> Result<(), String> {
    let chunk: Value = match serde_json::from_str(data) {
        Ok(v) => v,
        Err(_) => return Ok(()),
    };
    if let Some(err) = chunk.get("error") {
        let msg = err["message"].as_str().unwrap_or("provider error");
        return Err(msg.to_string());
    }
    if let Some(tier) = chunk["service_tier"].as_str() {
        builder.set_service_tier(tier);
    }
    if let Some(usage) = chunk.get("usage").filter(|u| !u.is_null()) {
        let cached = usage["prompt_tokens_details"]["cached_tokens"]
            .as_u64()
            .unwrap_or(0);
        let cache_write = usage["prompt_tokens_details"]["cache_write_tokens"]
            .as_u64()
            .unwrap_or(0);
        let prompt = usage["prompt_tokens"].as_u64().unwrap_or(0);
        builder.message.usage.input = prompt.saturating_sub(cached).saturating_sub(cache_write);
        builder.message.usage.cache_read = cached;
        builder.message.usage.cache_write = cache_write;
        builder.message.usage.cache_read_available = usage["prompt_tokens_details"]
            .get("cached_tokens")
            .or_else(|| usage["prompt_tokens_details"].get("cache_write_tokens"))
            .is_some();
        builder.message.usage.output = usage["completion_tokens"].as_u64().unwrap_or(0);
        if state.openrouter {
            super::apply_openrouter_cost(&mut builder.message.usage, usage);
        }
        // Some servers report reasoning tokens at the top level.
        let detail = usage["completion_tokens_details"]["reasoning_tokens"].as_u64();
        if let Some(r) = detail
            .filter(|&tokens| tokens > 0)
            .or_else(|| usage["reasoning_tokens"].as_u64())
            .or(detail)
        {
            builder.message.usage.reasoning = Some(r);
        }
    }
    if let Some(id) = chunk["id"].as_str() {
        builder.message.response_id = Some(id.to_string());
    }
    if let Some(m) = chunk["model"].as_str()
        && m != builder.message.model
    {
        builder.message.response_model = Some(m.to_string());
    }
    let Some(choice) = chunk["choices"].as_array().and_then(|c| c.first()) else {
        return Ok(());
    };
    if let Some(reason) = choice["finish_reason"].as_str() {
        state.finish_reason = Some(reason.to_string());
    }
    if state.openrouter
        && let Some(native) = choice["native_finish_reason"]
            .as_str()
            .filter(|native| !native.is_empty())
    {
        state.native_finish_reason = Some(native.to_string());
    }
    let delta = &choice["delta"];

    // DeepSeek-style reasoning stream.
    if let Some((field, reasoning)) = ["reasoning_content", "reasoning", "reasoning_text"]
        .into_iter()
        .find_map(|field| {
            delta[field]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(|text| (field, text))
        })
    {
        let idx = *state
            .thinking_idx
            .get_or_insert_with(|| builder.begin_thinking());
        builder.set_thinking_signature(idx, field.into());
        builder.append_thinking(idx, reasoning);
        state.reasoning_field = Some(field);
    }
    // Copilot sends one opaque value per reasoning segment. Like its VS Code
    // client, KISS replays the latest one with the joined reasoning text.
    if let Some(opaque) = delta["reasoning_opaque"].as_str().filter(|s| !s.is_empty()) {
        state
            .thinking_idx
            .get_or_insert_with(|| builder.begin_thinking());
        state.reasoning_opaque = Some(opaque.to_string());
    }
    if let Some(details) = delta["reasoning_details"].as_array() {
        for detail in details.iter().filter_map(streamed_reasoning_detail) {
            state
                .thinking_idx
                .get_or_insert_with(|| builder.begin_thinking());
            append_reasoning_detail(&mut state.reasoning_details, detail);
        }
    }
    if let Some(text) = delta["content"].as_str().filter(|s| !s.is_empty()) {
        finish_thinking(builder, state);
        let idx = *state.text_idx.get_or_insert_with(|| builder.begin_text());
        builder.append_text(idx, text);
    }
    if let Some(tool_calls) = delta["tool_calls"].as_array() {
        finish_thinking(builder, state);
        for tc in tool_calls {
            let provider_idx = tc["index"].as_u64().unwrap_or(0);
            let idx = match state.tool_map.get(&provider_idx) {
                Some(&i) => i,
                None => {
                    let id = tc["id"].as_str().unwrap_or_default().to_string();
                    let name = tc["function"]["name"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string();
                    let i = builder.begin_tool_call(id, name);
                    state.tool_map.insert(provider_idx, i);
                    i
                }
            };
            if let Some(args) = tc["function"]["arguments"]
                .as_str()
                .filter(|s| !s.is_empty())
            {
                builder.append_tool_args(idx, args);
            }
        }
    }
    Ok(())
}

fn build_request(
    model: &Model,
    context: &Context,
    options: &StreamOptions,
    compat: &Compat,
) -> Value {
    let mut messages: Vec<Value> = Vec::new();
    if let Some(system) = &context.system_prompt {
        let role = if compat.developer_role && model.reasoning {
            "developer"
        } else {
            "system"
        };
        messages.push(json!({"role": role, "content": system}));
    }
    for message in &context.messages {
        match message {
            Message::User(user) => match &user.content {
                UserContent::Text(t) => messages.push(json!({"role": "user", "content": t})),
                UserContent::Blocks(blocks) => {
                    let parts: Vec<Value> = blocks
                        .iter()
                        .filter_map(|b| match b {
                            ContentBlock::Text { text, .. } if !text.is_empty() => {
                                Some(json!({"type": "text", "text": text}))
                            }
                            ContentBlock::Text { .. } => None,
                            ContentBlock::Image { data, mime_type } => Some(json!({
                                "type": "image_url",
                                "image_url": {"url": format!("data:{mime_type};base64,{data}")},
                            })),
                            _ => None,
                        })
                        .collect();
                    messages.push(json!({"role": "user", "content": parts}));
                }
            },
            Message::Assistant(assistant) => {
                let text = assistant.text();
                let thinking: Vec<(&str, Option<&str>)> = assistant
                    .content
                    .iter()
                    .filter_map(|block| match block {
                        ContentBlock::Thinking {
                            thinking,
                            thinking_signature,
                            ..
                        } => Some((thinking.as_str(), thinking_signature.as_deref())),
                        _ => None,
                    })
                    .collect();
                let reasoning_details = thinking
                    .iter()
                    .find_map(|(_, signature)| parse_reasoning_details(*signature));
                let tool_calls: Vec<Value> = assistant
                    .tool_calls()
                    .map(|tc| {
                        json!({
                            "id": tc.id,
                            "type": "function",
                            "function": {
                                "name": tc.name,
                                "arguments": serde_json::to_string(&tc.arguments).unwrap_or_else(|_| "{}".into()),
                            },
                        })
                    })
                    .collect();
                let mut m = json!({"role": "assistant"});
                m["content"] = if text.is_empty() && !compat.non_null_assistant_content {
                    Value::Null
                } else {
                    Value::String(text)
                };
                if !tool_calls.is_empty() {
                    m["tool_calls"] = Value::Array(tool_calls);
                }
                // Copilot's opaque reasoning state: `{"field", "reasoning_opaque"}`.
                let opaque = thinking.iter().rev().find_map(|(_, signature)| {
                    let value: Value =
                        serde_json::from_str(signature.filter(|s| s.starts_with('{'))?).ok()?;
                    let opaque = value["reasoning_opaque"]
                        .as_str()
                        .filter(|s| !s.is_empty())?;
                    Some((
                        opaque.to_string(),
                        value["field"].as_str().map(str::to_string),
                    ))
                });
                let is_field = |field: &str| {
                    matches!(field, "reasoning" | "reasoning_content" | "reasoning_text")
                };
                let field = match &opaque {
                    Some((_, field)) => field.clone().filter(|field| is_field(field)),
                    None => thinking
                        .iter()
                        .find_map(|(_, signature)| signature.filter(|field| is_field(field)))
                        .map(str::to_string),
                };
                if let Some(details) = reasoning_details {
                    m["reasoning_details"] = Value::Array(details);
                } else if let Some(field) = field {
                    let reasoning = thinking
                        .iter()
                        .map(|(text, _)| *text)
                        .filter(|text| !text.trim().is_empty())
                        .collect::<Vec<_>>()
                        .join("\n");
                    if !reasoning.is_empty() {
                        m[field.as_str()] = Value::String(reasoning);
                    }
                }
                if let (None, Some((opaque, _))) = (m.get("reasoning_details"), opaque) {
                    m["reasoning_opaque"] = Value::String(opaque);
                }
                if compat.reasoning_content_on_assistant && m.get("reasoning_content").is_none() {
                    m["reasoning_content"] = Value::String(String::new());
                }
                messages.push(m);
            }
            Message::ToolResult(result) => {
                let text: String = result
                    .content
                    .iter()
                    .filter_map(|c| match c {
                        ContentBlock::Text { text, .. } => Some(text.as_str()),
                        ContentBlock::Image { .. } => Some("[image attached]"),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                // Empty or whitespace-only output fails with HTTP 400.
                let text = if text.trim().is_empty() {
                    "(no tool output)".into()
                } else {
                    text
                };
                messages.push(json!({
                    "role": "tool",
                    "tool_call_id": result.tool_call_id,
                    "content": text,
                }));
            }
        }
    }

    let mut body = json!({
        "model": model.id,
        "messages": messages,
        "stream": true,
    });
    if options.fast_mode && model.supports_fast_mode() {
        body["service_tier"] = json!("priority");
    }
    if compat.usage_in_streaming {
        body["stream_options"] = json!({"include_usage": true});
    }
    let max_tokens = super::request_max_tokens(model, context, options);
    body[compat.max_tokens_field] = json!(max_tokens);
    if let Some(priority) = compat.vllm_priority {
        body["priority"] = json!(priority);
    }
    if let Some(t) = options.temperature {
        body["temperature"] = json!(t);
    }
    if model.reasoning {
        let mapped_effort = model
            .thinking_level_map
            .get(options.reasoning.as_str())
            .map_or_else(
                || reasoning_effort(options.reasoning).map(str::to_string),
                Clone::clone,
            );
        match compat.thinking_format.as_deref() {
            Some("openrouter") => {
                if let Some(effort) = mapped_effort {
                    body["reasoning"] = json!({"effort": effort});
                }
            }
            // Qwen's toggle, with the effort where the model takes one.
            Some("qwen") => {
                let thinking = options.reasoning != crate::ThinkingLevel::Off;
                body["enable_thinking"] = json!(thinking);
                if thinking
                    && compat.reasoning_effort
                    && let Some(effort) = mapped_effort
                {
                    body["reasoning_effort"] = json!(effort);
                }
            }
            Some("deepseek") => {
                if options.reasoning != crate::ThinkingLevel::Off {
                    body["thinking"] = json!({"type": "enabled"});
                } else if model.thinking_level_map.get("off") != Some(&None) {
                    body["thinking"] = json!({"type": "disabled"});
                }
                if compat.reasoning_effort
                    && let Some(effort) = mapped_effort
                {
                    body["reasoning_effort"] = json!(effort);
                }
            }
            _ if compat.reasoning_effort => {
                if let Some(effort) = mapped_effort {
                    body["reasoning_effort"] = json!(effort);
                }
            }
            _ => {}
        }
        // Reasoning and the answer share max_tokens, so an uncapped
        // reasoning phase can use all of it and leave no answer.
        if let Some(field) = &compat.thinking_token_budget_field
            && let Some(budget) = thinking_token_budget(options.reasoning, max_tokens)
        {
            body[field.as_str()] = json!(budget);
        }
    }
    if !context.tools.is_empty() {
        body["tools"] = Value::Array(
            context
                .tools
                .iter()
                .map(|t| {
                    json!({
                        "type": "function",
                        "function": {
                            "name": t.name,
                            "description": t.description,
                            "parameters": t.parameters,
                        },
                    })
                })
                .collect(),
        );
    } else if compat.tools_with_tool_history
        && context.messages.iter().any(|message| match message {
            Message::ToolResult(_) => true,
            Message::Assistant(assistant) => assistant
                .content
                .iter()
                .any(|block| matches!(block, ContentBlock::ToolCall(_))),
            Message::User(_) => false,
        })
    {
        body["tools"] = json!([]);
    }
    if let Some(choice) = &options.tool_choice {
        body["tool_choice"] = choice.openai_chat_value();
    }
    if compat.prompt_cache_key
        && let Some(session) = &options.session_id
    {
        body["prompt_cache_key"] = json!(session);
    }
    let level_params = model
        .sampling_params_by_thinking_level
        .get(options.reasoning.as_str());
    for (key, value) in model
        .sampling_params
        .iter()
        .chain(level_params.into_iter().flatten())
        .chain(&options.sampling_params)
    {
        body[key] = value.clone();
    }
    body
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::OpenAICompat;

    fn model_with_compat(compat: OpenAICompat) -> Model {
        Model {
            id: "model".into(),
            name: "Model".into(),
            api: "openai-completions".into(),
            provider: "custom".into(),
            base_url: "http://localhost/v1".into(),
            reasoning: false,
            input: vec!["text".into()],
            cost: Default::default(),
            prompt_cache: None,
            context_window: 1_000,
            max_tokens: 100,
            compat: Some(compat),
            thinking_level_map: Default::default(),
            headers: Default::default(),
            sampling_params: Default::default(),
            sampling_params_by_thinking_level: Default::default(),
        }
    }

    #[test]
    fn finish_reason_requirement_can_be_overridden() {
        let required = detect_compat(&model_with_compat(OpenAICompat::default()));
        assert!(required.finish_reason);

        let lenient = detect_compat(&model_with_compat(OpenAICompat {
            supports_finish_reason: Some(false),
            ..Default::default()
        }));
        assert!(!lenient.finish_reason);
    }

    fn tool_history() -> Context {
        let mut assistant =
            crate::types::AssistantMessage::empty("openai-completions", "custom", "model");
        assistant
            .content
            .push(ContentBlock::ToolCall(crate::types::ToolCall {
                id: "call_1".into(),
                name: "read".into(),
                arguments: json!({"path": "a"}),
                thought_signature: None,
                arguments_error: None,
            }));
        Context {
            messages: vec![Message::Assistant(assistant)],
            ..Default::default()
        }
    }

    #[test]
    fn tool_history_compat_sends_empty_content_and_empty_tools() {
        let model = model_with_compat(OpenAICompat::default());
        let body = build_request(
            &model,
            &tool_history(),
            &StreamOptions::default(),
            &detect_compat(&model),
        );
        assert!(body.get("tools").is_none());
        assert_eq!(body["messages"][0]["content"], Value::Null);

        let model = model_with_compat(OpenAICompat {
            requires_non_null_assistant_content: Some(true),
            requires_tools_with_tool_history: Some(true),
            ..Default::default()
        });
        let body = build_request(
            &model,
            &tool_history(),
            &StreamOptions::default(),
            &detect_compat(&model),
        );
        assert_eq!(body["tools"], json!([]));
        assert_eq!(body["messages"][0]["content"], "");
    }

    #[test]
    fn prompt_cache_key_mode_controls_the_cache_key() {
        let options = StreamOptions {
            session_id: Some("session-one".into()),
            ..Default::default()
        };
        let key = |model: &Model| {
            build_request(model, &Context::default(), &options, &detect_compat(model))
                .get("prompt_cache_key")
                .cloned()
        };
        let mut openai = model_with_compat(OpenAICompat::default());
        openai.base_url = "https://api.openai.com/v1".into();
        assert_eq!(key(&openai), Some(json!("session-one")));
        assert_eq!(key(&model_with_compat(OpenAICompat::default())), None);
        let enabled = model_with_compat(OpenAICompat {
            prompt_cache_key_mode: Some(crate::PromptCacheKeyMode::Enabled),
            ..Default::default()
        });
        assert_eq!(key(&enabled), Some(json!("session-one")));
        openai.compat = Some(OpenAICompat {
            prompt_cache_key_mode: Some(crate::PromptCacheKeyMode::Disabled),
            ..Default::default()
        });
        assert_eq!(key(&openai), None);
    }

    #[test]
    fn vllm_priority_is_sent() {
        let model = model_with_compat(OpenAICompat {
            vllm_priority: Some(7),
            ..Default::default()
        });
        let body = build_request(
            &model,
            &Context::default(),
            &StreamOptions::default(),
            &detect_compat(&model),
        );
        assert_eq!(body["priority"], 7);
    }

    #[test]
    fn request_sampling_overrides_model_defaults() {
        let mut model = model_with_compat(OpenAICompat::default());
        model.sampling_params = [
            ("temperature".into(), json!(0.4)),
            ("top_p".into(), json!(0.8)),
        ]
        .into();
        let options = StreamOptions {
            sampling_params: [("temperature".into(), json!(0.2))].into(),
            ..Default::default()
        };
        let body = build_request(
            &model,
            &Context::default(),
            &options,
            &detect_compat(&model),
        );
        assert_eq!(body["temperature"], 0.2);
        assert_eq!(body["top_p"], 0.8);

        model.sampling_params_by_thinking_level = [(
            "high".into(),
            [
                ("top_p".into(), json!(0.95)),
                ("temperature".into(), json!(1.0)),
            ]
            .into(),
        )]
        .into();
        let high = StreamOptions {
            reasoning: crate::ThinkingLevel::High,
            ..options.clone()
        };
        let body = build_request(&model, &Context::default(), &high, &detect_compat(&model));
        assert_eq!(body["temperature"], 0.2);
        assert_eq!(body["top_p"], 0.95);
        let body = build_request(
            &model,
            &Context::default(),
            &options,
            &detect_compat(&model),
        );
        assert_eq!(body["top_p"], 0.8);
    }

    #[test]
    fn fast_mode_uses_priority_service_tier() {
        let mut model = model_with_compat(OpenAICompat::default());
        model.provider = "openai".into();
        let normal = build_request(
            &model,
            &Context::default(),
            &StreamOptions::default(),
            &detect_compat(&model),
        );
        assert!(normal.get("service_tier").is_none());

        let fast = build_request(
            &model,
            &Context::default(),
            &StreamOptions {
                fast_mode: true,
                ..Default::default()
            },
            &detect_compat(&model),
        );
        assert_eq!(fast["service_tier"], "priority");
    }

    #[test]
    fn only_openai_gets_the_developer_role_by_default() {
        let registry = crate::registry::Registry::from_builtin();
        for (reference, developer) in [
            ("cerebras/gpt-oss-120b", false),
            ("groq/openai/gpt-oss-120b", false),
            ("together/moonshotai/Kimi-K3", false),
            ("openrouter/openai/gpt-6.2-sol", false),
        ] {
            let (model, _) = registry.resolve(reference, None).expect(reference);
            assert_eq!(
                detect_compat(&model).developer_role,
                developer,
                "{reference}"
            );
        }
        let mut openai = model_with_compat(OpenAICompat::default());
        openai.provider = "openai".into();
        assert!(detect_compat(&openai).developer_role);
    }

    #[test]
    fn openrouter_empty_stop_with_an_upstream_failure_is_an_error() {
        let model = model_with_compat(OpenAICompat::default());
        let run = |delta: Value, native: &str| {
            let (sink, stream) = crate::EventStream::channel();
            let mut builder = PartialBuilder::new(&model, sink);
            let mut state = DecodeState {
                openrouter: true,
                ..Default::default()
            };
            let chunk = json!({"choices": [{
                "delta": delta,
                "finish_reason": "stop",
                "native_finish_reason": native,
            }]});
            handle_chunk(&chunk.to_string(), &mut builder, &mut state).unwrap();
            finish(builder, state, &model, true);
            futures::executor::block_on(stream.result())
        };
        let failed = run(json!({"reasoning": "thinking"}), "MALFORMED_RESPONSE");
        assert_eq!(failed.stop_reason, StopReason::Error);
        assert_eq!(
            failed.error_message.as_deref(),
            Some(
                "OpenRouter returned an empty response (native_finish_reason: MALFORMED_RESPONSE)"
            )
        );
        assert_eq!(
            failed.raw_stop_reason.as_deref(),
            Some("stop.MALFORMED_RESPONSE")
        );
        assert_eq!(run(json!({}), "end_turn").stop_reason, StopReason::Stop);
        // OpenRouter does not publish its clean native reasons, so an
        // unknown one is not a failure.
        assert_eq!(run(json!({}), "eos_token").stop_reason, StopReason::Stop);
        let answered = run(json!({"content": "Answer"}), "MALFORMED_RESPONSE");
        assert_eq!(answered.stop_reason, StopReason::Stop);
    }

    #[test]
    fn openrouter_billed_cost_replaces_the_catalog_estimate() {
        let mut model = model_with_compat(OpenAICompat::default());
        model.cost.input = 1.0;
        model.cost.output = 1.0;
        let usage = |accounting: Value| {
            let mut chunk = json!({
                "usage": {"prompt_tokens": 1_000_000, "completion_tokens": 1_000_000},
                "choices": []
            });
            chunk["usage"]
                .as_object_mut()
                .unwrap()
                .extend(accounting.as_object().unwrap().clone());
            let (sink, _stream) = crate::EventStream::channel();
            let mut builder = PartialBuilder::new(&model, sink);
            let mut state = DecodeState {
                openrouter: true,
                ..Default::default()
            };
            handle_chunk(&chunk.to_string(), &mut builder, &mut state).unwrap();
            let mut usage = builder.message.usage;
            crate::api::finalize_cost(&mut usage, &model);
            (usage.cost.total, usage.cost.total_from_provider)
        };
        assert_eq!(usage(json!({"cost": 0.5, "is_byok": false})), (0.5, true));
        assert_eq!(
            usage(json!({
                "cost": 0.1,
                "is_byok": true,
                "cost_details": {"upstream_inference_cost": 0.4}
            })),
            (0.5, true)
        );
        assert_eq!(
            usage(json!({
                "cost": 0.1,
                "is_byok": true,
                "cost_details": {
                    "upstream_inference_cost": null,
                    "upstream_inference_prompt_cost": 0.2,
                    "upstream_inference_completions_cost": 0.3
                }
            })),
            (0.6, true)
        );
        // Incomplete accounting keeps the catalog estimate.
        assert_eq!(usage(json!({"cost": 0.5})), (2.0, false));
        assert_eq!(usage(json!({"cost": -1, "is_byok": false})), (2.0, false));
        assert_eq!(
            usage(json!({"cost": 0.1, "is_byok": true, "cost_details": null})),
            (2.0, false)
        );
    }

    #[test]
    fn usage_tracks_reported_cache_reads_and_writes() {
        let model = model_with_compat(OpenAICompat::default());
        let (sink, _stream) = crate::EventStream::channel();
        let mut builder = PartialBuilder::new(&model, sink);
        handle_chunk(
            &json!({
                "usage": {
                    "prompt_tokens": 100,
                    "prompt_tokens_details": {
                        "cached_tokens": 40,
                        "cache_write_tokens": 10
                    },
                    "completion_tokens": 5
                },
                "choices": []
            })
            .to_string(),
            &mut builder,
            &mut DecodeState::default(),
        )
        .unwrap();

        assert_eq!(builder.message.usage.input, 50);
        assert_eq!(builder.message.usage.cache_read, 40);
        assert_eq!(builder.message.usage.cache_write, 10);
        assert!(builder.message.usage.cache_read_available);
    }

    #[test]
    fn explicit_tool_choice_is_sent_without_tool_definitions() {
        let model = model_with_compat(OpenAICompat::default());
        let context = Context {
            system_prompt: None,
            openai_responses_input: None,
            messages: Vec::new(),
            tools: Vec::new(),
        };
        let options = StreamOptions {
            tool_choice: Some(crate::ToolChoice::Function("read".into())),
            ..Default::default()
        };
        let body = build_request(&model, &context, &options, &detect_compat(&model));
        assert_eq!(body["tool_choice"]["type"], "function");
        assert_eq!(body["tool_choice"]["function"]["name"], "read");
        assert!(body.get("tools").is_none());
    }

    #[test]
    fn reasoning_fields_replay_separately_from_text() {
        for field in ["reasoning", "reasoning_content", "reasoning_text"] {
            let model = model_with_compat(OpenAICompat::default());
            let (sink, stream) = crate::EventStream::channel();
            let mut builder = PartialBuilder::new(&model, sink);
            let mut state = DecodeState::default();
            for delta in [
                json!({field: ""}),
                json!({field: "Think"}),
                json!({"content":"Answer"}),
            ] {
                handle_chunk(
                    &json!({"choices":[{"delta":delta}]}).to_string(),
                    &mut builder,
                    &mut state,
                )
                .unwrap();
            }
            state.finish_reason = Some("stop".into());
            finish(builder, state, &model, true);
            let output = futures::executor::block_on(stream.result());
            let context = Context {
                messages: vec![Message::Assistant(output)],
                ..Default::default()
            };
            let body = build_request(
                &model,
                &context,
                &StreamOptions::default(),
                &detect_compat(&model),
            );
            assert_eq!(body["messages"][0][field], "Think");
            assert_eq!(body["messages"][0]["content"], "Answer");
        }
    }

    #[test]
    fn copilot_reasoning_opaque_is_replayed_with_the_text() {
        let model = model_with_compat(OpenAICompat::default());
        let (sink, _stream) = crate::EventStream::channel();
        let mut builder = PartialBuilder::new(&model, sink);
        let mut state = DecodeState::default();
        for delta in [
            json!({"reasoning_text": "Step one.", "reasoning_opaque": "first"}),
            json!({"reasoning_text": " Step two.", "reasoning_opaque": "latest"}),
            json!({"content": "Answer"}),
        ] {
            handle_chunk(
                &json!({"choices":[{"delta":delta}]}).to_string(),
                &mut builder,
                &mut state,
            )
            .unwrap();
        }
        let context = Context {
            messages: vec![Message::Assistant(builder.message)],
            ..Default::default()
        };
        let body = build_request(
            &model,
            &context,
            &StreamOptions::default(),
            &detect_compat(&model),
        );
        let replayed = &body["messages"][0];
        assert_eq!(replayed["reasoning_text"], "Step one. Step two.");
        assert_eq!(replayed["reasoning_opaque"], "latest");
    }

    #[test]
    fn reasoning_detail_deltas_merge_and_replay() {
        let model = model_with_compat(OpenAICompat::default());
        let (sink, _stream) = crate::EventStream::channel();
        let mut builder = PartialBuilder::new(&model, sink);
        let mut state = DecodeState::default();
        for delta in [
            json!({"reasoning_details":[{"type":"reasoning.text","text":"The","index":0}]}),
            json!({"reasoning_details":[{"type":"reasoning.text","text":" answer","signature":"sig","format":"v1","index":0}]}),
            json!({"reasoning_details":[{"type":"reasoning.summary","summary":"Short","index":0}]}),
            json!({"reasoning_details":[{"type":"reasoning.summary","summary":" summary","format":"v1","index":0}]}),
            json!({"reasoning_details":[{"type":"reasoning.encrypted","data":"opaque","id":"r1"}]}),
        ] {
            handle_chunk(
                &json!({"choices":[{"delta":delta}]}).to_string(),
                &mut builder,
                &mut state,
            )
            .unwrap();
        }
        finish_thinking(&mut builder, &mut state);
        let ContentBlock::Thinking {
            thinking_signature: Some(signature),
            ..
        } = &builder.message.content[0]
        else {
            panic!("expected signed thinking block");
        };
        let details: Value = serde_json::from_str(signature).unwrap();
        assert_eq!(details[0]["text"], "The answer");
        assert_eq!(details[0]["signature"], "sig");
        assert_eq!(details[0]["format"], "v1");
        assert_eq!(details[1]["summary"], "Short summary");
        assert_eq!(details[2]["data"], "opaque");

        let context = Context {
            system_prompt: None,
            openai_responses_input: None,
            messages: vec![Message::Assistant(builder.message)],
            tools: Vec::new(),
        };
        let body = build_request(
            &model,
            &context,
            &StreamOptions::default(),
            &detect_compat(&model),
        );
        assert_eq!(body["messages"][0]["reasoning_details"], details);
    }

    #[test]
    fn reasoning_detail_signatures_survive_signature_only_and_indexed_deltas() {
        let model = model_with_compat(OpenAICompat::default());
        let details = |deltas: Vec<Value>| {
            let (sink, _stream) = crate::EventStream::channel();
            let mut builder = PartialBuilder::new(&model, sink);
            let mut state = DecodeState::default();
            for delta in deltas {
                let chunk = json!({"choices":[{"delta":{"reasoning_details":[delta]}}]});
                handle_chunk(&chunk.to_string(), &mut builder, &mut state).unwrap();
            }
            finish_thinking(&mut builder, &mut state);
            let ContentBlock::Thinking {
                thinking_signature: Some(signature),
                ..
            } = &builder.message.content[0]
            else {
                panic!("expected signed thinking block");
            };
            serde_json::from_str::<Value>(signature).unwrap()
        };
        // A late signature without text joins the entry it signs (#9534).
        assert_eq!(
            details(vec![
                json!({"type":"reasoning.text","text":"Read it.","index":0}),
                json!({"type":"reasoning.text","signature":"late","format":"anthropic-claude-v1","index":0}),
            ]),
            json!([{"type":"reasoning.text","text":"Read it.","index":0,"signature":"late","format":"anthropic-claude-v1"}])
        );
        // Alone, with null text, it is kept with empty text.
        assert_eq!(
            details(vec![
                json!({"type":"reasoning.text","text":null,"signature":"alone","index":0})
            ]),
            json!([{"type":"reasoning.text","text":"","signature":"alone","index":0}])
        );
        // Entries with different indexes keep their own signatures (#12615).
        assert_eq!(
            details(vec![
                json!({"type":"reasoning.text","index":0,"text":"","signature":"S0"}),
                json!({"type":"reasoning.text","index":1,"text":"Checking."}),
                json!({"type":"reasoning.text","index":1,"signature":"S1"}),
            ]),
            json!([
                {"type":"reasoning.text","index":0,"text":"","signature":"S0"},
                {"type":"reasoning.text","index":1,"text":"Checking.","signature":"S1"},
            ])
        );
    }

    #[test]
    fn image_only_user_messages_omit_empty_text_parts() {
        let model = model_with_compat(OpenAICompat::default());
        let context = Context {
            system_prompt: None,
            openai_responses_input: None,
            messages: vec![Message::User(crate::UserMessage {
                content: UserContent::Blocks(vec![
                    ContentBlock::text(""),
                    ContentBlock::Image {
                        data: "ZmFrZQ==".into(),
                        mime_type: "image/png".into(),
                    },
                ]),
                timestamp: 0,
            })],
            tools: Vec::new(),
        };
        let body = build_request(
            &model,
            &context,
            &StreamOptions::default(),
            &detect_compat(&model),
        );
        assert_eq!(body["messages"][0]["content"].as_array().unwrap().len(), 1);
        assert_eq!(body["messages"][0]["content"][0]["type"], "image_url");
    }

    #[test]
    fn openrouter_uses_nested_mapped_reasoning_effort() {
        let mut model = model_with_compat(OpenAICompat {
            thinking_format: Some("openrouter".into()),
            ..Default::default()
        });
        model.reasoning = true;
        model
            .thinking_level_map
            .insert("off".into(), Some("none".into()));
        model
            .thinking_level_map
            .insert("high".into(), Some("high".into()));
        let context = Context {
            system_prompt: None,
            openai_responses_input: None,
            messages: Vec::new(),
            tools: Vec::new(),
        };
        let high = build_request(
            &model,
            &context,
            &StreamOptions {
                reasoning: crate::ThinkingLevel::High,
                ..Default::default()
            },
            &detect_compat(&model),
        );
        assert_eq!(high["reasoning"]["effort"], "high");
        assert!(high.get("reasoning_effort").is_none());

        let off = build_request(
            &model,
            &context,
            &StreamOptions::default(),
            &detect_compat(&model),
        );
        assert_eq!(off["reasoning"]["effort"], "none");

        model.thinking_level_map.insert("off".into(), None);
        let mandatory = build_request(
            &model,
            &context,
            &StreamOptions::default(),
            &detect_compat(&model),
        );
        assert!(mandatory.get("reasoning").is_none());
    }

    #[test]
    fn qwen_toggles_thinking_and_caps_toggle_only_models() {
        let registry = crate::Registry::from_builtin();
        let context = Context {
            system_prompt: None,
            openai_responses_input: None,
            messages: Vec::new(),
            tools: Vec::new(),
        };
        let request = |id: &str, reasoning| {
            let (model, _) = registry.resolve(id, None).expect(id);
            build_request(
                &model,
                &context,
                &StreamOptions {
                    reasoning,
                    ..Default::default()
                },
                &detect_compat(&model),
            )
        };
        use crate::ThinkingLevel::{High, Medium, Off};

        // Pi v1.10.0: thinking off is off, not low.
        let off = request("qwen-token-plan/kimi-k3.1-pro", Off);
        assert_eq!(off["enable_thinking"], false);
        assert!(off.get("reasoning_effort").is_none());
        let high = request("qwen-token-plan/kimi-k3.1-pro", High);
        assert_eq!(high["enable_thinking"], true);
        assert_eq!(high["reasoning_effort"], "high");
        assert!(high.get("thinking_budget").is_none());

        // A toggle-only model takes no effort; its thinking is capped instead.
        let capped = request("qwen-token-plan/qwen3.7-max", Medium);
        assert_eq!(capped["enable_thinking"], true);
        assert!(capped.get("reasoning_effort").is_none());
        assert_eq!(capped["thinking_budget"], 8192);
        assert_eq!(thinking_token_budget(High, 5000), Some(3976));
        assert_eq!(thinking_token_budget(High, 1024), None);
        assert!(
            request("qwen-token-plan/qwen3.7-max", Off)
                .get("thinking_budget")
                .is_none()
        );
    }
}
