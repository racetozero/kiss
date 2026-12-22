//! Model descriptors.

use crate::ThinkingLevel;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelCost {
    /// USD per million input tokens.
    pub input: f64,
    pub output: f64,
    #[serde(default)]
    pub cache_read: f64,
    #[serde(default)]
    pub cache_write: f64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tiers: Vec<ModelCostTier>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelCostTier {
    pub input_tokens_above: u64,
    pub input: f64,
    pub output: f64,
    #[serde(default)]
    pub cache_read: f64,
    #[serde(default)]
    pub cache_write: f64,
}

/// Provider prompt-cache lifetimes, in seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptCache {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub short: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub long: Option<u64>,
}

/// Compatibility overrides for OpenAI-compatible chat-completions servers.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct OpenAICompat {
    pub supports_developer_role: Option<bool>,
    pub supports_reasoning_effort: Option<bool>,
    pub supports_usage_in_streaming: Option<bool>,
    pub supports_finish_reason: Option<bool>,
    pub requires_reasoning_content_on_assistant_messages: Option<bool>,
    pub thinking_format: Option<String>,
    /// A top-level request field, such as `thinking_budget`, that caps the
    /// thinking tokens of an OpenAI Chat Completions request.
    pub thinking_token_budget_field: Option<String>,
    pub max_tokens_field: Option<String>,
    pub vllm_priority: Option<i64>,
    pub supports_max_output_tokens: Option<bool>,
    pub force_adaptive_thinking: Option<bool>,
    pub supports_temperature: Option<bool>,
    pub supports_mid_convo_effort: Option<bool>,
    pub allow_empty_signature: Option<bool>,
    pub send_session_affinity_headers: Option<bool>,
    pub session_affinity_format: Option<String>,
    /// `prompt_cache_key` on OpenAI Chat Completions and Responses: `auto`
    /// (each API's default), `enabled` (always while caching), or
    /// `disabled` (never).
    pub prompt_cache_key_mode: Option<PromptCacheKeyMode>,
    /// Send `""` instead of `null` as the content of an assistant message
    /// that has only tool calls (OpenAI Chat Completions).
    pub requires_non_null_assistant_content: Option<bool>,
    /// Send `"tools": []` when a request has no tools but the history has
    /// tool calls, as some proxies in front of Anthropic require.
    pub requires_tools_with_tool_history: Option<bool>,
    /// Use Anthropic message threads. The default is on for a base URL on
    /// `api.anthropic.com`.
    pub supports_message_threads: Option<bool>,
    /// Send reasoning from earlier assistant messages back (Amazon Bedrock).
    /// Kimi K3 fails on Converse when it is sent. The default is true.
    pub supports_reasoning_replay: Option<bool>,
    /// How a Google model takes its thinking setting: `level` sends
    /// `thinkingLevel`, `budget` sends `thinkingBudget`. Without it the model
    /// ID decides, which misses IDs without a version such as `gemini-helium`.
    pub thinking_config: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PromptCacheKeyMode {
    Auto,
    Enabled,
    Disabled,
}

impl OpenAICompat {
    pub fn overlay(self, override_values: Self) -> Self {
        Self {
            supports_developer_role: override_values
                .supports_developer_role
                .or(self.supports_developer_role),
            supports_reasoning_effort: override_values
                .supports_reasoning_effort
                .or(self.supports_reasoning_effort),
            supports_usage_in_streaming: override_values
                .supports_usage_in_streaming
                .or(self.supports_usage_in_streaming),
            supports_finish_reason: override_values
                .supports_finish_reason
                .or(self.supports_finish_reason),
            requires_reasoning_content_on_assistant_messages: override_values
                .requires_reasoning_content_on_assistant_messages
                .or(self.requires_reasoning_content_on_assistant_messages),
            thinking_format: override_values.thinking_format.or(self.thinking_format),
            thinking_token_budget_field: override_values
                .thinking_token_budget_field
                .or(self.thinking_token_budget_field),
            max_tokens_field: override_values.max_tokens_field.or(self.max_tokens_field),
            vllm_priority: override_values.vllm_priority.or(self.vllm_priority),
            supports_max_output_tokens: override_values
                .supports_max_output_tokens
                .or(self.supports_max_output_tokens),
            force_adaptive_thinking: override_values
                .force_adaptive_thinking
                .or(self.force_adaptive_thinking),
            supports_temperature: override_values
                .supports_temperature
                .or(self.supports_temperature),
            supports_mid_convo_effort: override_values
                .supports_mid_convo_effort
                .or(self.supports_mid_convo_effort),
            allow_empty_signature: override_values
                .allow_empty_signature
                .or(self.allow_empty_signature),
            send_session_affinity_headers: override_values
                .send_session_affinity_headers
                .or(self.send_session_affinity_headers),
            session_affinity_format: override_values
                .session_affinity_format
                .or(self.session_affinity_format),
            prompt_cache_key_mode: override_values
                .prompt_cache_key_mode
                .or(self.prompt_cache_key_mode),
            requires_non_null_assistant_content: override_values
                .requires_non_null_assistant_content
                .or(self.requires_non_null_assistant_content),
            requires_tools_with_tool_history: override_values
                .requires_tools_with_tool_history
                .or(self.requires_tools_with_tool_history),
            supports_message_threads: override_values
                .supports_message_threads
                .or(self.supports_message_threads),
            supports_reasoning_replay: override_values
                .supports_reasoning_replay
                .or(self.supports_reasoning_replay),
            thinking_config: override_values.thinking_config.or(self.thinking_config),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Model {
    pub id: String,
    #[serde(default)]
    pub name: String,
    /// API dialect: "anthropic-messages", "openai-completions",
    /// "openai-responses", "openai-codex-responses",
    /// "azure-openai-responses", "cursor-agent",
    /// "google-generative-ai", or "google-vertex".
    pub api: String,
    pub provider: String,
    pub base_url: String,
    #[serde(default)]
    pub reasoning: bool,
    #[serde(default = "default_input")]
    pub input: Vec<String>,
    #[serde(default)]
    pub cost: ModelCost,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_cache: Option<PromptCache>,
    #[serde(default = "default_context_window")]
    pub context_window: u64,
    #[serde(default = "default_max_tokens")]
    pub max_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compat: Option<OpenAICompat>,
    /// Per-model translation from harness thinking levels to provider levels.
    /// A null value marks that input level as unsupported.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub thinking_level_map: BTreeMap<String, Option<String>>,
    /// Extra headers sent with every request for this model.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    /// Model request defaults. Per-request sampling values take precedence.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub sampling_params: BTreeMap<String, serde_json::Value>,
    /// Sampling values for one thinking level, keyed by level name. They
    /// override `sampling_params`; per-request values override both.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub sampling_params_by_thinking_level: BTreeMap<String, BTreeMap<String, serde_json::Value>>,
}

fn default_input() -> Vec<String> {
    vec!["text".to_string()]
}
fn default_context_window() -> u64 {
    128_000
}
fn default_max_tokens() -> u64 {
    16_384
}

impl Model {
    pub fn supports_images(&self) -> bool {
        self.input.iter().any(|i| i == "image")
    }

    pub fn display_name(&self) -> &str {
        if self.name.is_empty() {
            &self.id
        } else {
            &self.name
        }
    }

    /// Whether KISS has a provider-native low-latency request for this model.
    pub fn supports_fast_mode(&self) -> bool {
        match (self.provider.as_str(), self.api.as_str()) {
            ("anthropic", "anthropic-messages") => matches!(
                self.id.as_str(),
                id if id.starts_with("claude-opus-4-6")
                    || id.starts_with("claude-opus-4-7")
                    || id.starts_with("claude-opus-4-8")
                    || id.starts_with("claude-opus-5")
            ),
            ("openai" | "openai-codex" | "openrouter" | "xai", api) => matches!(
                api,
                "openai-completions" | "openai-responses" | "openai-codex-responses"
            ),
            ("amazon-bedrock", "bedrock-converse-stream") | ("google-vertex", "google-vertex") => {
                true
            }
            _ => false,
        }
    }

    /// The supported level after `current`, wrapping to the first.
    pub fn next_thinking_level(&self, current: ThinkingLevel) -> ThinkingLevel {
        let levels = self.supported_thinking_levels();
        let position = levels
            .iter()
            .position(|level| *level == current)
            .unwrap_or(0);
        levels[(position + 1) % levels.len()]
    }

    pub fn supported_thinking_levels(&self) -> Vec<ThinkingLevel> {
        if !self.reasoning {
            return vec![ThinkingLevel::Off];
        }
        ThinkingLevel::ALL
            .into_iter()
            .filter(|level| match self.thinking_level_map.get(level.as_str()) {
                Some(None) => false,
                None if matches!(level, ThinkingLevel::Xhigh | ThinkingLevel::Max) => false,
                _ => true,
            })
            .collect()
    }

    pub fn clamp_thinking_level(&self, level: ThinkingLevel) -> ThinkingLevel {
        let supported = self.supported_thinking_levels();
        if supported.contains(&level) {
            return level;
        }
        supported
            .iter()
            .copied()
            .find(|candidate| *candidate > level)
            .or_else(|| {
                supported
                    .iter()
                    .rev()
                    .copied()
                    .find(|candidate| *candidate < level)
            })
            .unwrap_or(ThinkingLevel::Off)
    }

    pub fn map_thinking_level(&self, level: ThinkingLevel) -> ThinkingLevel {
        let level = self.clamp_thinking_level(level);
        match self.thinking_level_map.get(level.as_str()) {
            Some(None) => ThinkingLevel::Off,
            Some(Some(mapped)) if mapped.eq_ignore_ascii_case("none") => ThinkingLevel::Off,
            Some(Some(mapped)) => {
                ThinkingLevel::parse(&mapped.to_ascii_lowercase()).unwrap_or(level)
            }
            None => level,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_cache_tiers_are_independently_optional() {
        let cache: PromptCache = serde_json::from_str(r#"{"short":300}"#).unwrap();
        assert_eq!(cache.short, Some(300));
        assert_eq!(cache.long, None);
    }

    fn model() -> Model {
        Model {
            id: "test".into(),
            name: "Test".into(),
            api: "openai-completions".into(),
            provider: "test".into(),
            base_url: "https://example.invalid".into(),
            reasoning: true,
            input: vec!["text".into()],
            cost: ModelCost::default(),
            prompt_cache: None,
            sampling_params: Default::default(),
            sampling_params_by_thinking_level: Default::default(),
            context_window: 1_000,
            max_tokens: 100,
            compat: None,
            thinking_level_map: BTreeMap::new(),
            headers: BTreeMap::new(),
        }
    }

    #[test]
    fn fast_mode_is_limited_to_implemented_provider_paths() {
        let mut model = model();
        model.provider = "openai".into();
        model.api = "openai-responses".into();
        assert!(model.supports_fast_mode());

        model.provider = "anthropic".into();
        model.api = "anthropic-messages".into();
        model.id = "claude-opus-4-6".into();
        assert!(model.supports_fast_mode());
        model.id = "claude-sonnet-4-6".into();
        assert!(!model.supports_fast_mode());

        model.provider = "google".into();
        model.api = "google-generative-ai".into();
        assert!(!model.supports_fast_mode());
    }

    #[test]
    fn thinking_level_map_preserves_maps_and_disables_levels() {
        let mut model = model();
        assert_eq!(
            model.map_thinking_level(ThinkingLevel::High),
            ThinkingLevel::High
        );
        model
            .thinking_level_map
            .insert("high".into(), Some("medium".into()));
        model.thinking_level_map.insert("minimal".into(), None);
        model
            .thinking_level_map
            .insert("max".into(), Some("unknown".into()));
        assert_eq!(
            model.map_thinking_level(ThinkingLevel::High),
            ThinkingLevel::Medium
        );
        assert_eq!(
            model.map_thinking_level(ThinkingLevel::Minimal),
            ThinkingLevel::Low
        );
        assert_eq!(
            model.map_thinking_level(ThinkingLevel::Max),
            ThinkingLevel::Max
        );
        model.thinking_level_map.insert("off".into(), None);
        assert_eq!(
            model.map_thinking_level(ThinkingLevel::Off),
            ThinkingLevel::Low
        );
    }
}
