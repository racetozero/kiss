//! Reads the files of `data/providers`, for the build script and for the tests of `src/catalog.rs`.

use serde_json::{Map, Value};
use std::collections::BTreeMap;

/// The files in the order of the registry, which decides between equal matches.
pub const FILES: &[&str] = &[
    "amazon-bedrock",
    "ant-ling",
    "anthropic",
    "azure",
    "baseten",
    "cerebras",
    "cloudflare-ai-gateway",
    "cloudflare-workers-ai",
    "cursor",
    "databricks-unity-gateway",
    "deepseek",
    "fireworks",
    "github-copilot",
    "google-ai-ultra",
    "google-vertex",
    "google",
    "groq",
    "huggingface",
    "kimi-coding",
    "meta",
    "minimax-cn",
    "minimax",
    "mistral",
    "moonshotai-cn",
    "moonshotai",
    "nvidia",
    "openai-codex",
    "openai",
    "opencode-go",
    "opencode",
    "openrouter",
    "qwen-token-plan-cn",
    "qwen-token-plan-individual",
    "qwen-token-plan-individual-cn",
    "qwen-token-plan",
    "radius",
    "snowflake-cortex",
    "together",
    "vercel-ai-gateway",
    "xai",
    "xiaomi-token-plan-ams",
    "xiaomi-token-plan-cn",
    "xiaomi-token-plan-sgp",
    "xiaomi",
    "zai-coding-cn",
    "zai",
];

/// Members that Pi has and kiss does not read. Another one of these only makes the table larger.
const UNUSED: &[&str] = &["type", "inputLimits"];
const UNUSED_IN_COMPAT: &[&str] = &[
    "cacheControlFormat",
    "chatTemplateArgs",
    "imageInput",
    "requiresToolCallId",
    "sendImageOptInHeader",
    "supportsAdditionalTools",
    "supportsCacheControlOnTools",
    "supportsEagerToolInputStreaming",
    "supportsExplicitPromptCacheMode",
    "supportsLongCacheRetention",
    "supportsMidConvoSystemMessages",
    "supportsMidConvoToolAdditions",
    "supportsMidConvoToolChanges",
    "supportsOpenAIGrammarTools",
    "supportsStore",
    "supportsStrictMode",
    "supportsStrictTools",
    "supportsToolSearch",
    "zaiToolStream",
];

/// The JSON object of a chat model.
pub type Model = Map<String, Value>;

pub fn text<'a>(model: &'a Model, name: &str) -> &'a str {
    model.get(name).and_then(Value::as_str).unwrap_or_default()
}

/// Adds the chat models of one file, by API and key. A later model with the same provider and ID
/// takes the place of an earlier one.
pub fn read(file: &str, models: &mut Vec<Model>) -> Result<(), String> {
    let apis: BTreeMap<String, BTreeMap<String, Model>> =
        serde_json::from_str(file).map_err(|error| error.to_string())?;
    for (key, mut model) in apis.into_values().flatten() {
        // Pi v0.99 uses operation-prefixed keys. Image and classifier entries are no chat models.
        if !matches!(text(&model, "type"), "" | "chat") {
            continue;
        }
        for name in ["id", "api", "provider", "baseUrl"] {
            if !model.get(name).is_some_and(Value::is_string) {
                return Err(format!("the chat model {key} has no text `{name}`"));
            }
        }
        // Mistral models also support its OpenAI-compatible chat API.
        // The native Conversations API is not needed by this harness.
        if text(&model, "api") == "mistral-conversations" {
            model.insert("api".into(), "openai-completions".into());
            model.insert("baseUrl".into(), "https://api.mistral.ai/v1".into());
            let levels = model.get("thinkingLevelMap").and_then(Value::as_object);
            if levels.is_some_and(|levels| !levels.is_empty()) {
                let compat = model
                    .entry("compat")
                    .or_insert_with(|| Value::Object(Map::new()));
                compat["supportsReasoningEffort"] = true.into();
            }
        }
        model.retain(|name, _| !UNUSED.contains(&name.as_str()));
        if let Some(Value::Object(compat)) = model.get_mut("compat") {
            compat.retain(|name, _| !UNUSED_IN_COMPAT.contains(&name.as_str()));
        }
        let [provider, id] = ["provider", "id"].map(|name| text(&model, name));
        let known = models
            .iter()
            .position(|other| text(other, "provider") == provider && text(other, "id") == id);
        match known {
            Some(at) => models[at] = model,
            None => models.push(model),
        }
    }
    Ok(())
}
