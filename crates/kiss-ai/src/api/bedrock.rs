//! Amazon Bedrock ConverseStream adapter. [`crate::aws`] finds the credentials, signs the request and
//! reads the frames of the reply.

use super::{PartialBuilder, thinking_budget};
use crate::aws::event_stream::{Decoder, Message as Frame};
use crate::aws::{self, Authorization, Call, ErrorForm, Signer};
use crate::environment::Environment;
use crate::event::EventSink;
use crate::model::Model;
use crate::stream::StreamOptions;
use crate::types::{ContentBlock, Context, Message, StopReason, UserContent};
use anyhow::{Context as _, Result};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::Serialize as _;
use serde_json::{Value, json};
use std::collections::{HashMap, hash_map::Entry};

const PROVIDER: &str = "amazon-bedrock";

pub async fn stream(model: &Model, context: &Context, options: &StreamOptions, sink: EventSink) {
    converse(&Environment::read(), model, context, options, sink).await;
}

async fn converse(
    env: &Environment,
    model: &Model,
    context: &Context,
    options: &StreamOptions,
    sink: EventSink,
) {
    let mut builder = PartialBuilder::new(model, sink);
    let body = match request_body(model, context, options) {
        Ok(body) => json_text(&body),
        Err(error) => {
            builder.fail(
                format!("Bedrock request setup failed: {error:#}"),
                false,
                model,
            );
            return;
        }
    };
    let result = tokio::select! {
        result = exchange(env, model, options, body, &mut builder) => result,
        _ = options.cancel.cancelled() => {
            builder.fail("Request aborted", true, model);
            return;
        }
    };
    match result {
        Err(error) => builder.fail(error, false, model),
        Ok(Some(StopReason::Error)) => {
            let reason = builder.message.raw_stop_reason.clone().unwrap_or_default();
            builder.fail(format!("Bedrock stopped with: {reason}"), false, model);
        }
        Ok(Some(reason)) => builder.finish(reason, model),
        Ok(None) => builder.fail(
            super::stream_error("the Bedrock response ended without a stop reason"),
            false,
            model,
        ),
    }
}

/// Sends the request and reads the reply. Answers why the model stopped, if it said so.
async fn exchange(
    env: &Environment,
    model: &Model,
    options: &StreamOptions,
    body: Vec<u8>,
    builder: &mut PartialBuilder,
) -> Result<Option<StopReason>, String> {
    let region = bedrock_region(model);
    let mut call = Call {
        method: kiss_net::Method::POST,
        endpoint: bedrock_endpoint(env, model, &region),
        path: format!("/model/{}/converse-stream", aws::encoded(&model.id)),
        headers: vec![("content-type", "application/json".to_owned())],
        body: body.into(),
        signer: None,
        errors: ErrorForm::Json(&[
            "AccessDeniedException",
            "InternalServerException",
            "ModelErrorException",
            "ModelNotReadyException",
            "ModelTimeoutException",
            "ResourceNotFoundException",
            "ServiceUnavailableException",
            "ThrottlingException",
            "ValidationException",
        ]),
    };
    let profile = crate::auth::provider_env(PROVIDER, "AWS_PROFILE");
    let token = options
        .credential
        .as_ref()
        .map(crate::ResolvedCredential::value)
        .filter(|token| !token.is_empty());
    match aws::authorize(env, &region, profile.as_deref(), token).await {
        Ok(Authorization::Bearer(token)) => {
            call.headers
                .push(("authorization", format!("Bearer {token}")));
        }
        Ok(Authorization::Keys(keys)) => {
            call.signer = Some(Signer {
                keys,
                service: "bedrock",
                region,
            });
        }
        Err(error) => {
            return Err(format!(
                "Bedrock request failed: dispatch failure: other: {error}"
            ));
        }
    }
    let mut response = call
        .send()
        .await
        .map_err(|error| format!("Bedrock request failed: {error}"))?;

    let failed = |why: String| format!("Bedrock stream failed: {why}");
    let mut decoder = Decoder::default();
    let mut reader = Reader {
        builder,
        blocks: HashMap::new(),
        stop_reason: None,
    };
    loop {
        let frame = decoder
            .next()
            .map_err(|why| failed(format!("response error: {why}")))?;
        if let Some(frame) = frame {
            if options.cancel.is_cancelled() {
                // One read can bring many frames. The caller sees the cancellation here at once.
                std::future::pending::<()>().await;
            }
            reader.read(&frame).map_err(failed)?;
            continue;
        }
        let chunk = response.chunk().await.map_err(|error| {
            let cause = std::error::Error::source(&error).map(super::with_causes);
            failed(format!(
                "dispatch failure: io error: {}",
                cause.unwrap_or_else(|| error.to_string())
            ))
        })?;
        match chunk {
            Some(chunk) => decoder.push(&chunk),
            None if decoder.is_complete() => return Ok(reader.stop_reason),
            None => return Err(failed("response error: unexpected end of stream".into())),
        }
    }
}

/// Turns the frames of a reply into events of the builder.
struct Reader<'a> {
    builder: &'a mut PartialBuilder,
    /// Our index and the kind of each open block, by the index that Bedrock gives it.
    blocks: HashMap<i64, (usize, BlockKind)>,
    stop_reason: Option<StopReason>,
}

#[derive(Clone, Copy)]
enum BlockKind {
    Text,
    Thinking,
    Tool,
}

impl Reader<'_> {
    fn read(&mut self, frame: &Frame) -> Result<(), String> {
        let unread = |why: String| format!("response error: failed to unmarshall message: {why}");
        let need = |name: &str| {
            frame.header(name).ok_or_else(|| {
                unread(format!(
                    "expected response to include {name} header, but it was missing"
                ))
            })
        };
        match need(":message-type")? {
            "event" => {}
            "exception" => {
                let body = String::from_utf8_lossy(&frame.payload);
                return Err(exception_text(need(":exception-type")?, &body));
            }
            other => return Err(unread(format!("unrecognized `:message-type`: {other}"))),
        }
        let kind = need(":event-type")?;
        let event = match serde_json::from_slice::<Value>(&frame.payload) {
            Ok(event) if event.is_object() => Ok(event),
            Ok(_) => Err("type mismatch: expected object"),
            Err(_) => Err("invalid input: unexpected end of input in object"),
        };
        match kind {
            "messageStart" => event.map(|_| self.builder.start()),
            "contentBlockStart" => event.and_then(|event| self.block_start(&event)),
            "contentBlockDelta" => event.and_then(|event| self.block_delta(&event)),
            "contentBlockStop" => event.map(|event| self.block_stop(&event)),
            "messageStop" => event.and_then(|event| self.message_stop(&event)),
            "metadata" => event.map(|event| self.metadata(&event)),
            _ => return Ok(()),
        }
        .map_err(|why| {
            let (first, rest) = kind.split_at(1);
            let shape = first.to_ascii_uppercase() + rest;
            unread(format!("failed to unmarshall {shape}: {why}"))
        })
    }

    fn block_start(&mut self, event: &Value) -> Result<(), &'static str> {
        let Some(start) = event.get("start") else {
            return Ok(());
        };
        if let ("toolUse", tool) = union_member(start)? {
            let id = text_or_empty(&tool["toolUseId"])?;
            let name = text_or_empty(&tool["name"])?;
            let index = self.builder.begin_tool_call(id.into(), name.into());
            self.blocks
                .insert(block_index(event), (index, BlockKind::Tool));
        }
        Ok(())
    }

    fn block_delta(&mut self, event: &Value) -> Result<(), &'static str> {
        let Some(delta) = event.get("delta") else {
            return Ok(());
        };
        let builder = &mut *self.builder;
        let open = self.blocks.entry(block_index(event));
        match union_member(delta)? {
            ("text", delta) => {
                let delta = text(delta)?;
                let (index, _) = *open.or_insert_with(|| (builder.begin_text(), BlockKind::Text));
                builder.append_text(index, delta);
            }
            ("toolUse", delta) => {
                let input = text_or_empty(&delta["input"])?;
                if let Entry::Occupied(open) = open
                    && let &(index, BlockKind::Tool) = open.get()
                {
                    builder.append_tool_args(index, input);
                }
            }
            ("reasoningContent", delta) => {
                let (kind, delta) = union_member(delta)?;
                let (index, _) =
                    *open.or_insert_with(|| (builder.begin_thinking(), BlockKind::Thinking));
                match kind {
                    "text" => builder.append_thinking(index, text(delta)?),
                    "signature" => builder.set_thinking_signature(index, text(delta)?.into()),
                    "redactedContent" => {
                        builder.set_thinking_signature(index, format!("redacted:{}", text(delta)?))
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn block_stop(&mut self, event: &Value) {
        match self.blocks.remove(&block_index(event)) {
            Some((index, BlockKind::Text)) => self.builder.end_text(index),
            Some((index, BlockKind::Thinking)) => self.builder.end_thinking(index),
            Some((index, BlockKind::Tool)) => self.builder.end_tool_call(index, None),
            None => {}
        }
    }

    fn message_stop(&mut self, event: &Value) -> Result<(), &'static str> {
        let reason = event.get("stopReason").ok_or("stop_reason was missing: stop_reason was not specified but it is required when building MessageStopEvent")?;
        let reason = text(reason)?;
        self.builder.message.raw_stop_reason = Some(reason.to_owned());
        self.stop_reason = Some(map_stop_reason(reason));
        Ok(())
    }

    fn metadata(&mut self, event: &Value) {
        let Some(reported) = event.get("usage") else {
            return;
        };
        let count = |name: &str| reported[name].as_u64();
        let read = count("cacheReadInputTokens");
        let written = count("cacheWriteInputTokens");
        let usage = &mut self.builder.message.usage;
        usage.input = count("inputTokens").unwrap_or_default();
        usage.output = count("outputTokens").unwrap_or_default();
        usage.cache_read_available = read.or(written).is_some();
        usage.cache_read = read.unwrap_or_default();
        usage.cache_write = written.unwrap_or_default();
        usage.cache_write_1h = reported["cacheDetails"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|detail| detail["ttl"] == "1h")
            .filter_map(|detail| detail["inputTokens"].as_u64())
            .sum();
    }
}

/// The text of an exception in the stream. Only these five have a form of their own there.
fn exception_text(kind: &str, body: &str) -> String {
    let name = match kind {
        "internalServerException" => Some("InternalServerException"),
        "modelStreamErrorException" => Some("ModelStreamErrorException"),
        "serviceUnavailableException" => Some("ServiceUnavailableException"),
        "throttlingException" => Some("ThrottlingException"),
        "validationException" => Some("ValidationException"),
        _ => None,
    };
    aws::exception_text(kind, name, body)
}

fn block_index(event: &Value) -> i64 {
    event["contentBlockIndex"].as_i64().unwrap_or_default()
}

/// The name and the value of the one member that a union has.
fn union_member(union: &Value) -> Result<(&str, &Value), &'static str> {
    let members = union.as_object().ok_or("type mismatch: expected object")?;
    let mut members = members.iter();
    match (members.next(), members.next()) {
        (Some((name, value)), None) => Ok((name, value)),
        (None, _) => Err("expected a union variant"),
        _ => Err("invalid input: encountered mixed variants in union"),
    }
}

fn text(value: &Value) -> Result<&str, &'static str> {
    value.as_str().ok_or("type mismatch: expected string")
}

fn text_or_empty(value: &Value) -> Result<&str, &'static str> {
    if value.is_null() { Ok("") } else { text(value) }
}

fn map_stop_reason(reason: &str) -> StopReason {
    match reason {
        "end_turn" | "stop_sequence" => StopReason::Stop,
        "max_tokens" | "model_context_window_exceeded" => StopReason::Length,
        "tool_use" => StopReason::ToolUse,
        _ => StopReason::Error,
    }
}

/// The JSON as the SDK wrote it: a large number is `1e21`, where serde_json has `1e+21`.
fn json_text(body: &Value) -> Vec<u8> {
    struct Numbers;
    impl serde_json::ser::Formatter for Numbers {
        fn write_f64<W: ?Sized + std::io::Write>(
            &mut self,
            writer: &mut W,
            number: f64,
        ) -> std::io::Result<()> {
            write!(writer, "{}", json!(number).to_string().replace('+', ""))
        }
    }
    let mut text = Vec::new();
    body.serialize(&mut serde_json::Serializer::with_formatter(
        &mut text, Numbers,
    ))
    .expect("JSON always has a text");
    text
}

fn request_body(model: &Model, context: &Context, options: &StreamOptions) -> Result<Value> {
    let max_tokens = super::request_max_tokens(model, context, options);
    let mut body = json!({"messages": convert_messages(model, context)?});
    if let Some(prompt) = &context.system_prompt
        && !prompt.trim().is_empty()
    {
        body["system"] = json!([{"text": prompt}]);
    }
    body["inferenceConfig"] = json!({"maxTokens": i32::try_from(max_tokens)?});
    if let Some(temperature) = options.temperature {
        // The API has a 32-bit number here. Its shortest digits say it best.
        let digits = (temperature as f32).to_string();
        body["inferenceConfig"]["temperature"] = json!(digits.parse::<f64>()?);
    }
    if !context.tools.is_empty() {
        let tools: Vec<Value> = context
            .tools
            .iter()
            .map(|tool| {
                json!({"toolSpec": {
                    "name": tool.name,
                    "description": tool.description,
                    "inputSchema": {"json": tool.parameters},
                }})
            })
            .collect();
        body["toolConfig"] = json!({"tools": tools});
    }
    if let Some(fields) = reasoning_fields(model, options.reasoning, max_tokens) {
        body["additionalModelRequestFields"] = fields;
    }
    if options.fast_mode {
        body["serviceTier"] = json!({"type": "priority"});
    }
    Ok(body)
}

/// OpenAI models on Bedrock take a reasoning effort, not a thinking budget.
/// gpt-oss takes a flat `reasoning_effort` and accepts only low, medium, and high.
/// Other families than Claude and GPT, such as Kimi K3 and GLM 5.3, take a flat
/// `reasoning_effort` from the thinking level map. `max_tokens` is the
/// request's output limit; a thinking budget must stay below it.
fn reasoning_fields(model: &Model, level: crate::ThinkingLevel, max_tokens: u64) -> Option<Value> {
    use crate::ThinkingLevel::*;
    if !model.reasoning {
        return None;
    }
    let id = model.id.to_ascii_lowercase();
    let name = model.name.to_ascii_lowercase();
    let claude = id.contains("claude") || name.contains("claude");
    if !claude && !id.contains("gpt-") {
        // Converse does not check this value, so send only mapped values. Off
        // is sent too: without a value, Kimi K3.1 reasons at max.
        return model
            .thinking_level_map
            .get(level.as_str())
            .cloned()
            .flatten()
            .map(|effort| serde_json::json!({ "reasoning_effort": effort }));
    }
    if level == Off {
        return None;
    }
    if id.contains("gpt-oss") {
        let effort = match level {
            Medium => "medium",
            High | Xhigh | Max => "high",
            _ => "low",
        };
        return Some(serde_json::json!({ "reasoning_effort": effort }));
    }
    if id.contains("gpt-") {
        let effort = model
            .thinking_level_map
            .get(level.as_str())
            .cloned()
            .flatten()
            .unwrap_or_else(|| {
                match level {
                    Off | Minimal | Low => "low",
                    Medium => "medium",
                    High => "high",
                    Xhigh => "xhigh",
                    Max => "max",
                }
                .into()
            });
        return Some(serde_json::json!({ "reasoning": { "effort": effort } }));
    }
    thinking_budget(level, max_tokens).map(
        |budget| serde_json::json!({ "thinking": { "type": "enabled", "budget_tokens": budget } }),
    )
}

fn bedrock_region(model: &Model) -> String {
    arn_region(&model.id)
        .or_else(|| crate::auth::provider_env(PROVIDER, "AWS_REGION"))
        .or_else(|| crate::auth::provider_env(PROVIDER, "AWS_DEFAULT_REGION"))
        .or_else(|| endpoint_region(&model.base_url))
        .unwrap_or_else(|| "us-east-1".into())
}

fn arn_region(model_id: &str) -> Option<String> {
    let mut parts = model_id.split(':');
    (parts.next() == Some("arn"))
        .then(|| {
            let _partition = parts.next()?;
            (parts.next()? == "bedrock").then_some(parts.next()?.to_string())
        })
        .flatten()
}

fn endpoint_region(base_url: &str) -> Option<String> {
    let host = url::Url::parse(base_url)
        .ok()?
        .host_str()?
        .to_ascii_lowercase();
    let suffix = host
        .strip_prefix("bedrock-runtime.")
        .or_else(|| host.strip_prefix("bedrock-runtime-fips."))?;
    suffix
        .strip_suffix(".amazonaws.com")
        .or_else(|| suffix.strip_suffix(".amazonaws.com.cn"))
        .map(str::to_string)
}

/// The catalog's address, unless a region or a profile is configured and the address is only the
/// standard one of some region.
fn bedrock_endpoint(env: &Environment, model: &Model, region: &str) -> String {
    let is_configured = ["AWS_REGION", "AWS_DEFAULT_REGION", "AWS_PROFILE"]
        .iter()
        .any(|name| crate::auth::provider_env(PROVIDER, name).is_some());
    if endpoint_region(&model.base_url).is_none() || !is_configured {
        return model.base_url.trim_end_matches('/').to_owned();
    }
    let host = match env.var("AWS_USE_FIPS_ENDPOINT") {
        Some(value) if value.eq_ignore_ascii_case("true") => "bedrock-runtime-fips",
        _ => "bedrock-runtime",
    };
    aws::endpoint(env, "BEDROCK_RUNTIME", host, region)
}

fn convert_messages(model: &Model, context: &Context) -> Result<Vec<Value>> {
    let replay_reasoning = model
        .compat
        .as_ref()
        .and_then(|compat| compat.supports_reasoning_replay)
        != Some(false);
    let mut messages: Vec<(&str, Vec<Value>)> = Vec::new();
    for message in &context.messages {
        let (role, content) = match message {
            Message::User(user) => match &user.content {
                UserContent::Text(text) => ("user", vec![required_text(text)]),
                UserContent::Blocks(blocks) => ("user", convert_user_blocks(blocks)?),
            },
            Message::Assistant(assistant) => {
                let blocks = assistant.content.iter();
                let content: Vec<Value> = blocks
                    .filter_map(|block| convert_assistant_block(block, replay_reasoning))
                    .collect();
                if content.is_empty() {
                    continue;
                }
                ("assistant", content)
            }
            Message::ToolResult(result) => {
                let text = result
                    .content
                    .iter()
                    .filter_map(|block| match block {
                        ContentBlock::Text { text, .. } => Some(text.as_str()),
                        ContentBlock::Image { .. } => Some("[image attached]"),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                let result = json!({"toolResult": {
                    "toolUseId": super::anthropic_tool_id(&result.tool_call_id),
                    "content": [{"text": if text.is_empty() { "<empty>" } else { &text }}],
                    "status": if result.is_error { "error" } else { "success" },
                }});
                ("user", vec![result])
            }
        };
        // Bedrock wants the roles to alternate.
        match messages.last_mut() {
            Some((last, earlier)) if *last == role => earlier.extend(content),
            _ => messages.push((role, content)),
        }
    }
    Ok(messages
        .into_iter()
        .map(|(role, content)| json!({"role": role, "content": content}))
        .collect())
}

fn convert_assistant_block(block: &ContentBlock, replay_reasoning: bool) -> Option<Value> {
    match block {
        ContentBlock::Text { text, .. } if !text.trim().is_empty() => Some(json!({"text": text})),
        ContentBlock::Thinking {
            thinking_signature,
            redacted: true,
            ..
        } if replay_reasoning => {
            let encoded = thinking_signature.as_deref()?.strip_prefix("redacted:")?;
            let bytes = STANDARD.decode(encoded).ok()?;
            Some(json!({"reasoningContent": {"redactedContent": STANDARD.encode(bytes)}}))
        }
        ContentBlock::Thinking {
            thinking,
            thinking_signature,
            redacted: false,
        } if replay_reasoning && !thinking.trim().is_empty() => {
            let mut text = json!({"text": thinking});
            if let Some(signature) = thinking_signature {
                text["signature"] = json!(signature);
            }
            Some(json!({"reasoningContent": {"reasoningText": text}}))
        }
        ContentBlock::ToolCall(call) => Some(json!({"toolUse": {
            "toolUseId": super::anthropic_tool_id(&call.id),
            "name": call.name,
            "input": call.arguments,
        }})),
        _ => None,
    }
}

fn convert_user_blocks(blocks: &[ContentBlock]) -> Result<Vec<Value>> {
    let mut output = Vec::new();
    for block in blocks {
        match block {
            ContentBlock::Text { text, .. } if !text.trim().is_empty() => {
                output.push(json!({"text": text}));
            }
            ContentBlock::Image { data, mime_type } => {
                // Sessions saved before images were scaled on entry can hold
                // images that Bedrock refuses.
                let fitted = crate::images::fit_base64_image(data);
                let (data, mime_type) = fitted
                    .as_deref()
                    .map_or((data.as_str(), mime_type.as_str()), |(data, mime_type)| {
                        (data.as_str(), *mime_type)
                    });
                let bytes = STANDARD.decode(data).context("decode Bedrock image")?;
                let format = match mime_type {
                    "image/jpeg" => "jpeg",
                    "image/gif" => "gif",
                    "image/webp" => "webp",
                    _ => "png",
                };
                let source = json!({"bytes": STANDARD.encode(bytes)});
                output.push(json!({"image": {"format": format, "source": source}}));
            }
            _ => {}
        }
    }
    if output.is_empty() {
        output.push(required_text(""));
    }
    Ok(output)
}

fn required_text(text: &str) -> Value {
    json!({"text": if text.trim().is_empty() { "<empty>" } else { text }})
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AssistantEvent;
    use crate::types::{ToolDef, UserMessage};
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    #[test]
    fn oversized_images_are_scaled_before_sending() {
        let mut jpeg = Vec::new();
        image::DynamicImage::ImageRgb8(image::RgbImage::new(4000, 1000))
            .write_to(
                &mut std::io::Cursor::new(&mut jpeg),
                image::ImageFormat::Jpeg,
            )
            .unwrap();
        let blocks = convert_user_blocks(&[ContentBlock::Image {
            data: STANDARD.encode(&jpeg),
            mime_type: "image/jpeg".into(),
        }])
        .unwrap();
        let block = &blocks[0]["image"];
        assert_eq!(block["format"], "jpeg");
        let bytes = STANDARD
            .decode(block["source"]["bytes"].as_str().unwrap())
            .unwrap();
        let sent = image::load_from_memory(&bytes).unwrap();
        assert_eq!((sent.width(), sent.height()), (2000, 500));
    }

    fn model() -> Model {
        Model {
            id: "anthropic.claude-test-v1:0".into(),
            name: "test".into(),
            api: "bedrock-converse-stream".into(),
            provider: "amazon-bedrock".into(),
            base_url: "https://bedrock-runtime.us-west-2.amazonaws.com".into(),
            reasoning: true,
            input: vec!["text".into()],
            cost: Default::default(),
            prompt_cache: None,
            context_window: 1000,
            max_tokens: 100,
            compat: None,
            thinking_level_map: Default::default(),
            headers: Default::default(),
            sampling_params: Default::default(),
            sampling_params_by_thinking_level: Default::default(),
        }
    }

    #[test]
    fn region_comes_from_standard_endpoint() {
        assert_eq!(
            endpoint_region(&model().base_url).as_deref(),
            Some("us-west-2")
        );
        assert_eq!(endpoint_region("https://proxy.example/x"), None);
        assert_eq!(arn_region("arn:aws:s3:x"), None);
        assert_eq!(
            arn_region("arn:aws:bedrock:ca-central-1:123:inference-profile/x").as_deref(),
            Some("ca-central-1")
        );
    }

    #[test]
    fn kimi_takes_the_mapped_effort_and_no_earlier_reasoning() {
        let (kimi, _) = crate::registry::Registry::from_builtin()
            .resolve("amazon-bedrock/us.moonshotai.kimi-k3.1", None)
            .unwrap();
        for (level, effort) in [
            (crate::ThinkingLevel::Off, "none"),
            (crate::ThinkingLevel::High, "high"),
        ] {
            assert_eq!(
                reasoning_fields(&kimi, level, kimi.max_tokens).unwrap(),
                serde_json::json!({"reasoning_effort": effort})
            );
        }
        let mut reply = crate::AssistantMessage::empty(&kimi.api, &kimi.provider, &kimi.id);
        reply.content = vec![
            ContentBlock::Thinking {
                thinking: "earlier reasoning".into(),
                thinking_signature: Some("sig".into()),
                redacted: false,
            },
            ContentBlock::text("answer"),
        ];
        let reply = Message::Assistant(reply);
        let context = Context {
            messages: vec![reply],
            ..Default::default()
        };
        let messages = convert_messages(&kimi, &context).unwrap();
        assert_eq!(
            json!(messages),
            json!([{"role": "assistant", "content": [{"text": "answer"}]}])
        );
        let messages = convert_messages(&model(), &context).unwrap();
        assert_eq!(
            messages[0]["content"],
            json!([
                {"reasoningContent": {"reasoningText": {"text": "earlier reasoning", "signature": "sig"}}},
                {"text": "answer"},
            ])
        );
    }

    #[test]
    fn fast_mode_uses_priority_service_tier() {
        let tier = |fast_mode| {
            let options = StreamOptions {
                fast_mode,
                ..Default::default()
            };
            request_body(&model(), &Context::default(), &options).unwrap()["serviceTier"].clone()
        };
        assert_eq!(tier(false), Value::Null);
        assert_eq!(tier(true), json!({"type": "priority"}));
    }

    #[test]
    fn converts_messages_and_tools_to_the_body() {
        let context = Context {
            system_prompt: Some("system".into()),
            openai_responses_input: None,
            messages: vec![Message::User(UserMessage {
                content: UserContent::Text("hello".into()),
                timestamp: 1,
            })],
            tools: vec![ToolDef {
                name: "read".into(),
                description: "read a file".into(),
                parameters: json!({"type":"object","properties":{"path":{"type":"string"}}}),
            }],
        };
        let options = StreamOptions {
            temperature: Some(0.7),
            ..Default::default()
        };
        assert_eq!(
            request_body(&model(), &context, &options).unwrap(),
            json!({
                "messages": [{"role": "user", "content": [{"text": "hello"}]}],
                "system": [{"text": "system"}],
                "inferenceConfig": {"maxTokens": 1, "temperature": 0.7},
                "toolConfig": {"tools": [{"toolSpec": {
                    "name": "read",
                    "description": "read a file",
                    "inputSchema": {"json": {"type":"object","properties":{"path":{"type":"string"}}}},
                }}]},
            })
        );
    }

    #[test]
    fn numbers_have_the_form_of_the_sdk() {
        let body = json!({"a": 1e21, "b": 1e-7, "c": 1.0, "d": u64::MAX, "e": "1e+21"});
        assert_eq!(
            String::from_utf8(json_text(&body)).unwrap(),
            r#"{"a":1e21,"b":1e-7,"c":1.0,"d":18446744073709551615,"e":"1e+21"}"#
        );
    }

    #[test]
    fn openai_models_use_reasoning_effort() {
        let mut gpt = model();
        gpt.id = "global.openai.gpt-6.1-sol".into();
        assert_eq!(
            reasoning_fields(&gpt, crate::ThinkingLevel::Xhigh, gpt.max_tokens).unwrap(),
            serde_json::json!({"reasoning": {"effort": "xhigh"}})
        );
        gpt.id = "openai.gpt-oss-120b-1:0".into();
        assert_eq!(
            reasoning_fields(&gpt, crate::ThinkingLevel::Max, gpt.max_tokens).unwrap(),
            serde_json::json!({"reasoning_effort": "high"})
        );
        assert!(reasoning_fields(&gpt, crate::ThinkingLevel::Off, gpt.max_tokens).is_none());
        assert!(
            reasoning_fields(&model(), crate::ThinkingLevel::High, model().max_tokens).unwrap()["thinking"].is_object()
        );
    }

    #[test]
    fn maps_all_common_stop_reasons() {
        assert_eq!(map_stop_reason("end_turn"), StopReason::Stop);
        assert_eq!(map_stop_reason("max_tokens"), StopReason::Length);
        assert_eq!(map_stop_reason("tool_use"), StopReason::ToolUse);
        assert_eq!(map_stop_reason("guardrail_intervened"), StopReason::Error);
    }

    /// Serves these replies in turn, and answers the events and the requests of one stream.
    async fn converse_with(
        variables: &[(&str, &str)],
        credential: Option<crate::ResolvedCredential>,
        replies: Vec<Vec<u8>>,
    ) -> (Vec<AssistantEvent>, Vec<String>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut model = model();
        model.base_url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let mut requests = Vec::new();
            for reply in replies {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"}}") {
                    assert!(socket.read_buf(&mut request).await.unwrap() > 0);
                }
                requests.push(String::from_utf8(request).unwrap());
                socket.write_all(&reply).await.unwrap();
            }
            requests
        });
        let env = Environment {
            vars: variables
                .iter()
                .map(|(name, value)| (name.to_string(), value.to_string()))
                .collect(),
            home: None,
        };
        let options = StreamOptions {
            credential,
            ..Default::default()
        };
        let (sink, mut stream) = crate::EventStream::channel();
        converse(&env, &model, &Context::default(), &options, sink).await;
        let mut events = Vec::new();
        while let Some(event) = stream.next().await {
            events.push(event);
        }
        (events, server.await.unwrap())
    }

    fn refusal(status: &str, kind: &str, body: &str) -> Vec<u8> {
        let length = body.len();
        format!("HTTP/1.1 {status}\r\nx-amzn-errortype: {kind}\r\ncontent-length: {length}\r\nconnection: close\r\n\r\n{body}").into()
    }

    #[tokio::test]
    async fn a_signed_request_streams_its_events_and_a_passing_failure_is_tried_again() {
        let mut reply = b"HTTP/1.1 200 OK\r\ncontent-type: application/vnd.amazon.eventstream\r\nconnection: close\r\n\r\n".to_vec();
        for (kind, event) in [
            ("messageStart", r#"{"role":"assistant"}"#),
            (
                "contentBlockDelta",
                r#"{"contentBlockIndex":0,"delta":{"text":"a"}}"#,
            ),
            ("contentBlockStop", r#"{"contentBlockIndex":0}"#),
            (
                "contentBlockStart",
                r#"{"contentBlockIndex":1,"start":{"toolUse":{"toolUseId":"t","name":"read"}}}"#,
            ),
            (
                "contentBlockDelta",
                r#"{"contentBlockIndex":1,"delta":{"toolUse":{"input":"{\"n\":1}"}}}"#,
            ),
            ("contentBlockStop", r#"{"contentBlockIndex":1}"#),
            ("messageStop", r#"{"stopReason":"tool_use"}"#),
            (
                "metadata",
                r#"{"usage":{"inputTokens":3,"outputTokens":2,"cacheReadInputTokens":1}}"#,
            ),
        ] {
            let headers = [(":event-type", kind), (":message-type", "event")];
            reply.extend(crate::aws::event_stream::encode(&headers, event));
        }
        let busy = refusal(
            "503 Service Unavailable",
            "ServiceUnavailableException",
            r#"{"message":"busy"}"#,
        );
        let (events, requests) = converse_with(
            &[
                ("AWS_ACCESS_KEY_ID", "AKID"),
                ("AWS_SECRET_ACCESS_KEY", "secret"),
                ("AWS_SESSION_TOKEN", "st"),
            ],
            None,
            vec![busy, reply],
        )
        .await;
        let Some(AssistantEvent::Done { message, .. }) = events.last() else {
            panic!("{events:?}");
        };
        assert_eq!(message.stop_reason, StopReason::ToolUse);
        assert_eq!(message.text(), "a");
        assert_eq!(
            message.tool_calls().next().unwrap().arguments,
            json!({"n": 1})
        );
        assert_eq!((message.usage.input, message.usage.cache_read), (3, 1));
        assert_eq!(requests.len(), 2);
        assert!(
            requests[1].starts_with(
                "POST /model/anthropic.claude-test-v1%3A0/converse-stream HTTP/1.1\r\n"
            )
        );
        for part in [
            "Credential=AKID/",
            "/us-east-1/bedrock/aws4_request",
            "SignedHeaders=content-type;host;x-amz-date;x-amz-security-token,",
            "x-amz-security-token: st\r\n",
        ] {
            assert!(requests[1].contains(part), "{part}: {}", requests[1]);
        }
    }

    #[tokio::test]
    async fn a_bearer_token_needs_no_keys_and_a_wrong_request_is_not_tried_again() {
        let (events, requests) = converse_with(
            &[("AWS_BEARER_TOKEN_BEDROCK", "variable")],
            Some(crate::ResolvedCredential::api_key("saved")),
            vec![refusal(
                "400 Bad Request",
                "ValidationException:http://x",
                r#"{"message":"no"}"#,
            )],
        )
        .await;
        let error = events.last().unwrap().terminal_message().unwrap();
        assert_eq!(
            error.error_message.as_deref(),
            Some("Bedrock request failed: service error: ValidationException: no")
        );
        assert!(requests[0].contains("authorization: Bearer saved\r\n"));
    }
}
