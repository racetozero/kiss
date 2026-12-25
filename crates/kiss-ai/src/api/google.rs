//! Google Generative AI (Gemini) adapter.

use super::{PartialBuilder, apply_provider_headers, thinking_budget};
use crate::event::EventSink;
use crate::model::Model;
use crate::sse::{SseEvent, SseParser};
use crate::stream::{StreamOptions, http_client};
use crate::types::{ContentBlock, Context, Message, StopReason, UserContent};
use futures::StreamExt;
use serde_json::{Value, json};

pub async fn stream(model: &Model, context: &Context, options: &StreamOptions, sink: EventSink) {
    let mut builder = PartialBuilder::new(model, sink);
    let Some(credential) = options.credential.as_ref() else {
        builder.fail(
            format!(
                "no API key for provider {} (set GEMINI_API_KEY)",
                model.provider
            ),
            false,
            model,
        );
        return;
    };
    let api_key = credential.value().to_string();
    let body = build_request(model, context, options);
    let url = match google_url(model) {
        Ok(url) => url,
        Err(error) => {
            builder.fail(error.to_string(), false, model);
            return;
        }
    };
    let mut request = http_client()
        .post(&url)
        .header("content-type", "application/json")
        .json(&body);
    // It holds the whole conversation once more, and the answer can take minutes.
    drop(body);
    if priority_header(model, options).is_some() {
        request = request.header("X-Vertex-AI-LLM-Shared-Request-Type", "priority");
    }
    if credential.is_bearer() {
        request = request.bearer_auth(&api_key);
    } else if model.api == "google-vertex" {
        if let Some(token) = api_key.strip_prefix("vertex-oauth:") {
            request = request.bearer_auth(token);
        } else {
            request = request.header("x-goog-api-key", &api_key);
        }
    } else {
        request = request.header("x-goog-api-key", &api_key);
    }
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
    let mut state = DecodeState::default();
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
    // A stream may end without the blank line after its last event.
    parser.finish(&mut events);
    for event in events.drain(..) {
        if let Err(msg) = handle_chunk(&event.data, &mut builder, &mut state) {
            builder.fail(msg, false, model);
            return;
        }
    }

    if let Some(idx) = state.text_idx.take() {
        builder.end_text(idx);
    }
    if let Some(idx) = state.thinking_idx.take() {
        builder.end_thinking(idx);
    }
    builder.message.raw_stop_reason = state.finish_reason.clone();
    let stop = match state.finish_reason.as_deref() {
        // CONTINUATION: the request's token limit came first. KISS does not
        // resume with the continuation token.
        Some("MAX_TOKENS" | "CONTINUATION") => StopReason::Length,
        Some("STOP") => StopReason::Stop,
        // A blocked prompt gets no candidate and no finish reason. Retrying
        // the same prompt does not help.
        None if state.prompt_block.is_some() => {
            let message = state.prompt_block.take().unwrap_or_default();
            builder.fail(message, false, model);
            return;
        }
        // The last chunk carries finishReason, so its absence means the
        // stream was cut off.
        None => {
            builder.fail(
                super::stream_error("the response ended before the provider sent a finish reason"),
                false,
                model,
            );
            return;
        }
        Some(other) => {
            builder.fail(format!("generation stopped: {other}"), false, model);
            return;
        }
    };
    builder.finish(stop, model);
}

fn priority_header(model: &Model, options: &StreamOptions) -> Option<&'static str> {
    (options.fast_mode && model.supports_fast_mode()).then_some("priority")
}

fn google_url(model: &Model) -> anyhow::Result<String> {
    if model.api != "google-vertex" {
        return Ok(format!(
            "{}/models/{}:streamGenerateContent?alt=sse",
            model.base_url.trim_end_matches('/'),
            model.id
        ));
    }
    let project = crate::auth::provider_env("google-vertex", "GOOGLE_CLOUD_PROJECT")
        .or_else(|| crate::auth::provider_env("google-vertex", "GCLOUD_PROJECT"))
        .ok_or_else(|| anyhow::anyhow!("Google Vertex needs GOOGLE_CLOUD_PROJECT"))?;
    let location = crate::auth::provider_env("google-vertex", "GOOGLE_CLOUD_LOCATION")
        .ok_or_else(|| anyhow::anyhow!("Google Vertex needs GOOGLE_CLOUD_LOCATION"))?;
    Ok(vertex_url(model, &project, &location))
}

fn vertex_url(model: &Model, project: &str, location: &str) -> String {
    let base_url = if model.base_url.is_empty() {
        format!("https://{location}-aiplatform.googleapis.com")
    } else {
        model.base_url.replace("{location}", location)
    };
    format!(
        "{}/v1/projects/{project}/locations/{location}/publishers/google/models/{}:streamGenerateContent?alt=sse",
        base_url.trim_end_matches('/'),
        model.id
    )
}

#[derive(Default)]
struct DecodeState {
    text_idx: Option<usize>,
    thinking_idx: Option<usize>,
    finish_reason: Option<String>,
    /// Why Google blocked the prompt, sent instead of a candidate.
    prompt_block: Option<String>,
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
        return Err(err["message"]
            .as_str()
            .unwrap_or("provider error")
            .to_string());
    }
    if let Some(usage) = chunk.get("usageMetadata") {
        let cached = usage["cachedContentTokenCount"].as_u64().unwrap_or(0);
        let prompt = usage["promptTokenCount"].as_u64().unwrap_or(0);
        builder.message.usage.input = prompt.saturating_sub(cached);
        builder.message.usage.cache_read = cached;
        builder.message.usage.cache_read_available = usage.get("cachedContentTokenCount").is_some();
        let thoughts = usage["thoughtsTokenCount"].as_u64().unwrap_or(0);
        builder.message.usage.output =
            usage["candidatesTokenCount"].as_u64().unwrap_or(0) + thoughts;
        if thoughts > 0 {
            builder.message.usage.reasoning = Some(thoughts);
        }
    }
    if let Some(id) = chunk["responseId"].as_str() {
        builder.message.response_id = Some(id.to_string());
    }
    let feedback = &chunk["promptFeedback"];
    if state.prompt_block.is_none()
        && let Some(reason) = feedback["blockReason"].as_str()
    {
        let mut details = vec![format!("Google prompt blocked: {reason}")];
        if let Some(message) = feedback["blockReasonMessage"].as_str() {
            details.push(message.to_string());
        }
        let ratings: Vec<String> = feedback["safetyRatings"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|rating| {
                let category = rating["category"].as_str()?;
                Some(match rating["probability"].as_str() {
                    Some(probability) => format!("{category} ({probability})"),
                    None => category.to_string(),
                })
            })
            .collect();
        if !ratings.is_empty() {
            let label = if ratings.len() == 1 {
                "rating"
            } else {
                "ratings"
            };
            details.push(format!("Safety {label}: {}", ratings.join(", ")));
        }
        state.prompt_block = Some(details.join(". "));
    }
    let Some(candidate) = chunk["candidates"].as_array().and_then(|c| c.first()) else {
        return Ok(());
    };
    if let Some(reason) = candidate["finishReason"].as_str() {
        state.finish_reason = Some(reason.to_string());
    }
    if let Some(parts) = candidate["content"]["parts"].as_array() {
        for part in parts {
            if let Some(fc) = part.get("functionCall") {
                if let Some(t_idx) = state.thinking_idx.take() {
                    builder.end_thinking(t_idx);
                }
                if let Some(idx) = state.text_idx.take() {
                    builder.end_text(idx);
                }
                let name = fc["name"].as_str().unwrap_or_default().to_string();
                let id = format!("call_{}", uuid::Uuid::new_v4().simple());
                let idx = builder.begin_tool_call(id, name);
                if let Some(sig) = part["thoughtSignature"].as_str() {
                    builder.set_tool_thought_signature(idx, sig.to_string());
                }
                builder.end_tool_call(idx, Some(fc["args"].clone()));
            } else if let Some(text) = part["text"].as_str() {
                if part["thought"].as_bool() == Some(true) {
                    let idx = *state
                        .thinking_idx
                        .get_or_insert_with(|| builder.begin_thinking());
                    builder.append_thinking(idx, text);
                    if let Some(sig) = part["thoughtSignature"].as_str() {
                        builder.set_thinking_signature(idx, sig.to_string());
                    }
                } else {
                    if let Some(t_idx) = state.thinking_idx.take() {
                        builder.end_thinking(t_idx);
                    }
                    let idx = *state.text_idx.get_or_insert_with(|| builder.begin_text());
                    builder.append_text(idx, text);
                }
            }
        }
    }
    Ok(())
}

fn build_request(model: &Model, context: &Context, options: &StreamOptions) -> Value {
    let mut contents: Vec<Value> = Vec::new();
    for message in &context.messages {
        match message {
            Message::User(user) => {
                let parts = match &user.content {
                    UserContent::Text(t) => json!([{ "text": t }]),
                    UserContent::Blocks(blocks) => Value::Array(
                        blocks
                            .iter()
                            .filter_map(|b| match b {
                                ContentBlock::Text { text, .. } => Some(json!({"text": text})),
                                ContentBlock::Image { data, mime_type } => Some(json!({
                                    "inlineData": {"mimeType": mime_type, "data": data},
                                })),
                                _ => None,
                            })
                            .collect(),
                    ),
                };
                contents.push(json!({"role": "user", "parts": parts}));
            }
            Message::Assistant(assistant) => {
                let mut parts: Vec<Value> = Vec::new();
                for block in &assistant.content {
                    match block {
                        ContentBlock::Text { text, .. } => {
                            if !text.is_empty() {
                                parts.push(json!({"text": text}));
                            }
                        }
                        ContentBlock::ToolCall(tc) => {
                            let mut part = json!({
                                "functionCall": {"name": tc.name, "args": tc.arguments},
                            });
                            if let Some(sig) = &tc.thought_signature {
                                part["thoughtSignature"] = json!(sig);
                            }
                            parts.push(part);
                        }
                        // Thinking text is not replayed. Signatures ride on tool calls.
                        ContentBlock::Thinking { .. } | ContentBlock::Image { .. } => {}
                    }
                }
                if !parts.is_empty() {
                    contents.push(json!({"role": "model", "parts": parts}));
                }
            }
            Message::ToolResult(result) => {
                let text: String = result
                    .content
                    .iter()
                    .filter_map(|c| match c {
                        ContentBlock::Text { text, .. } => Some(text.as_str()),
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
                contents.push(json!({
                    "role": "user",
                    "parts": [{
                        "functionResponse": {
                            "name": result.tool_name,
                            "response": {"output": text},
                        },
                    }],
                }));
            }
        }
    }

    let mut generation_config = json!({
        "maxOutputTokens": super::request_max_tokens(model, context, options),
    });
    if let Some(t) = options.temperature {
        generation_config["temperature"] = json!(t);
    }
    if model.reasoning {
        let level = model.map_thinking_level(options.reasoning);
        let id = model.id.to_ascii_lowercase();
        // The catalog's `compat.thinkingConfig` decides first. Without it,
        // Gemini 3, and Gemini 4 and later such as gemini-4-argon, take a
        // level, not a budget.
        let gemini_major = id
            .split("gemini-")
            .nth(1)
            .and_then(|rest| rest.split(|c: char| !c.is_ascii_digit()).next())
            .and_then(|major| major.parse::<u32>().ok());
        let takes_level = match model
            .compat
            .as_ref()
            .and_then(|compat| compat.thinking_config.as_deref())
        {
            Some(format) => format == "level",
            None => {
                gemini_major.is_some_and(|major| major >= 3)
                    || matches!(
                        id.as_str(),
                        "gemini-flash-latest" | "gemini-flash-lite-latest"
                    )
                    || id.contains("gemma-4")
                    || id.contains("gemma4")
            }
        };
        if takes_level && level != crate::ThinkingLevel::Off {
            generation_config["thinkingConfig"] = json!({
                "thinkingLevel": level.as_str().to_ascii_uppercase(),
                "includeThoughts": true,
            });
        } else if let Some(budget) =
            thinking_budget(level, super::request_max_tokens(model, context, options))
        {
            generation_config["thinkingConfig"] = json!({
                "thinkingBudget": budget,
                "includeThoughts": true,
            });
        }
    }

    let mut body = json!({
        "contents": contents,
        "generationConfig": generation_config,
    });
    if let Some(system) = &context.system_prompt {
        body["systemInstruction"] = json!({"parts": [{"text": system}]});
    }
    if !context.tools.is_empty() {
        body["tools"] = json!([{
            "functionDeclarations": context
                .tools
                .iter()
                .map(|t| json!({
                    "name": t.name,
                    "description": t.description,
                    "parameters": sanitize_schema(&t.parameters, false),
                }))
                .collect::<Vec<Value>>(),
        }]);
    }
    body
}

/// Gemini rejects some JSON Schema keywords and ignores `const`. Strip the
/// unsupported keywords, and send string and number `const` values as
/// single-value `enum`s. `name_map` marks an object whose keys are names,
/// such as `properties`. Property names and literal data stay unchanged.
fn sanitize_schema(schema: &Value, name_map: bool) -> Value {
    const NAME_MAPS: &[&str] = &[
        "properties",
        "patternProperties",
        "$defs",
        "definitions",
        "dependentSchemas",
        "dependencies",
    ];
    const SUBSCHEMAS: &[&str] = &[
        "unevaluatedProperties",
        "propertyNames",
        "items",
        "prefixItems",
        "additionalItems",
        "unevaluatedItems",
        "contains",
        "allOf",
        "anyOf",
        "oneOf",
        "not",
        "if",
        "then",
        "else",
        "contentSchema",
    ];
    match schema {
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| sanitize_schema(item, false))
                .collect(),
        ),
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (key, value) in map {
                let value = if name_map || SUBSCHEMAS.contains(&key.as_str()) {
                    sanitize_schema(value, false)
                } else if NAME_MAPS.contains(&key.as_str()) {
                    sanitize_schema(value, true)
                } else if matches!(key.as_str(), "additionalProperties" | "$schema" | "default") {
                    continue;
                } else {
                    value.clone()
                };
                out.insert(key.clone(), value);
            }
            if !name_map
                && !out.contains_key("enum")
                && out
                    .get("const")
                    .is_some_and(|value| value.is_string() || value.is_number())
                && let Some(value) = out.remove("const")
            {
                out.insert("enum".into(), json!([value]));
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

#[cfg(test)]
mod vertex_tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn calls_in_one_chunk_get_different_ids() {
        let model = crate::Registry::from_builtin()
            .provider_default("google")
            .unwrap();
        let (sink, _events) = crate::event::EventStream::channel();
        let mut builder = PartialBuilder::new(&model, sink);
        let call = json!({"functionCall": {"name": "read", "args": {}}});
        let chunk = json!({"candidates": [{"content": {"parts": [call, call]}}]});
        handle_chunk(
            &chunk.to_string(),
            &mut builder,
            &mut DecodeState::default(),
        )
        .unwrap();
        let ids: Vec<&str> = builder
            .message
            .content
            .iter()
            .filter_map(|block| match block {
                ContentBlock::ToolCall(call) => Some(call.id.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(ids.len(), 2);
        assert_ne!(ids[0], ids[1]);
    }

    #[test]
    fn tool_schemas_send_const_as_enum_and_keep_property_names() {
        let schema = json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "mode": {"const": "fast", "default": "fast"},
                "default": {"type": "number", "const": 2},
                "const": {"type": "boolean", "const": true},
                "choice": {"anyOf": [{"const": "a"}, {"const": "b", "enum": ["b"]}]},
            },
            "examples": [{"const": "literal"}],
        });
        assert_eq!(
            sanitize_schema(&schema, false),
            json!({
                "type": "object",
                "properties": {
                    "mode": {"enum": ["fast"]},
                    "default": {"type": "number", "enum": [2]},
                    "const": {"type": "boolean", "const": true},
                    "choice": {"anyOf": [{"enum": ["a"]}, {"const": "b", "enum": ["b"]}]},
                },
                "examples": [{"const": "literal"}],
            })
        );
    }

    #[test]
    fn builds_vertex_stream_url() {
        let model = Model {
            id: "gemini-test".into(),
            name: String::new(),
            api: "google-vertex".into(),
            provider: "google-vertex".into(),
            base_url: "https://{location}-aiplatform.googleapis.com".into(),
            reasoning: false,
            input: vec!["text".into()],
            cost: Default::default(),
            prompt_cache: None,
            context_window: 100,
            max_tokens: 10,
            compat: None,
            thinking_level_map: BTreeMap::new(),
            headers: BTreeMap::new(),
            sampling_params: Default::default(),
            sampling_params_by_thinking_level: Default::default(),
        };
        assert_eq!(
            vertex_url(&model, "project-one", "us-central1"),
            "https://us-central1-aiplatform.googleapis.com/v1/projects/project-one/locations/us-central1/publishers/google/models/gemini-test:streamGenerateContent?alt=sse"
        );
        assert!(priority_header(&model, &StreamOptions::default()).is_none());
        assert_eq!(
            priority_header(
                &model,
                &StreamOptions {
                    fast_mode: true,
                    ..Default::default()
                }
            ),
            Some("priority")
        );
    }

    #[test]
    fn gemini_three_uses_discrete_thinking_levels() {
        let mut model = Model {
            id: "gemini-3-flash-preview".into(),
            name: String::new(),
            api: "google-generative-ai".into(),
            provider: "google".into(),
            base_url: "https://example.invalid".into(),
            reasoning: true,
            input: vec!["text".into()],
            cost: Default::default(),
            prompt_cache: None,
            context_window: 100,
            max_tokens: 10,
            compat: None,
            thinking_level_map: BTreeMap::new(),
            headers: BTreeMap::new(),
            sampling_params: Default::default(),
            sampling_params_by_thinking_level: Default::default(),
        };
        model
            .thinking_level_map
            .insert("low".into(), Some("medium".into()));
        let body = build_request(
            &model,
            &Context::default(),
            &StreamOptions {
                reasoning: crate::ThinkingLevel::Low,
                ..Default::default()
            },
        );
        assert_eq!(
            body["generationConfig"]["thinkingConfig"]["thinkingLevel"],
            "MEDIUM"
        );
        assert!(
            body["generationConfig"]["thinkingConfig"]
                .get("thinkingBudget")
                .is_none()
        );

        model.id = "gemini-4-argon".into();
        let body = build_request(
            &model,
            &Context::default(),
            &StreamOptions {
                reasoning: crate::ThinkingLevel::Low,
                ..Default::default()
            },
        );
        assert_eq!(
            body["generationConfig"]["thinkingConfig"]["thinkingLevel"],
            "MEDIUM"
        );
    }

    #[test]
    fn catalog_thinking_config_decides_for_ids_without_a_version() {
        let helium = crate::registry::Registry::from_builtin()
            .resolve("google/gemini-helium", None)
            .expect("catalog has gemini-helium on google")
            .0;
        let body = build_request(
            &helium,
            &Context::default(),
            &StreamOptions {
                reasoning: crate::ThinkingLevel::High,
                ..Default::default()
            },
        );
        assert_eq!(
            body["generationConfig"]["thinkingConfig"]["thinkingLevel"],
            "HIGH"
        );

        let mut budget = helium.clone();
        budget.id = "gemini-4-argon".into();
        budget.compat.as_mut().unwrap().thinking_config = Some("budget".into());
        let body = build_request(
            &budget,
            &Context::default(),
            &StreamOptions {
                reasoning: crate::ThinkingLevel::High,
                ..Default::default()
            },
        );
        assert!(
            body["generationConfig"]["thinkingConfig"]
                .get("thinkingLevel")
                .is_none()
        );
    }
}
