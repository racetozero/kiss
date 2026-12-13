//! Model catalog: built-in entries plus a `~/.kiss/agent/models.json`
//! overlay for custom providers (Ollama, vLLM, proxies, ...).

use crate::model::{Model, ModelCost, OpenAICompat, PromptCache};
use crate::types::ThinkingLevel;
use anyhow::{Context as _, Result};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

/// Generated model data verified against `@earendil-works/pi-ai` 1.8.0.
const BUILTIN_PROVIDER_CATALOGS: &[&str] = &[
    include_str!("../data/providers/amazon-bedrock.json"),
    include_str!("../data/providers/ant-ling.json"),
    include_str!("../data/providers/anthropic.json"),
    include_str!("../data/providers/azure.json"),
    include_str!("../data/providers/baseten.json"),
    include_str!("../data/providers/cerebras.json"),
    include_str!("../data/providers/cloudflare-ai-gateway.json"),
    include_str!("../data/providers/cloudflare-workers-ai.json"),
    include_str!("../data/providers/cursor.json"),
    include_str!("../data/providers/databricks-unity-gateway.json"),
    include_str!("../data/providers/deepseek.json"),
    include_str!("../data/providers/fireworks.json"),
    include_str!("../data/providers/github-copilot.json"),
    include_str!("../data/providers/google-ai-ultra.json"),
    include_str!("../data/providers/google-vertex.json"),
    include_str!("../data/providers/google.json"),
    include_str!("../data/providers/groq.json"),
    include_str!("../data/providers/huggingface.json"),
    include_str!("../data/providers/kimi-coding.json"),
    include_str!("../data/providers/meta.json"),
    include_str!("../data/providers/minimax-cn.json"),
    include_str!("../data/providers/minimax.json"),
    include_str!("../data/providers/mistral.json"),
    include_str!("../data/providers/moonshotai-cn.json"),
    include_str!("../data/providers/moonshotai.json"),
    include_str!("../data/providers/nvidia.json"),
    include_str!("../data/providers/openai-codex.json"),
    include_str!("../data/providers/openai.json"),
    include_str!("../data/providers/opencode-go.json"),
    include_str!("../data/providers/opencode.json"),
    include_str!("../data/providers/openrouter.json"),
    include_str!("../data/providers/qwen-token-plan-cn.json"),
    include_str!("../data/providers/qwen-token-plan-individual.json"),
    include_str!("../data/providers/qwen-token-plan-individual-cn.json"),
    include_str!("../data/providers/qwen-token-plan.json"),
    include_str!("../data/providers/radius.json"),
    include_str!("../data/providers/snowflake-cortex.json"),
    include_str!("../data/providers/together.json"),
    include_str!("../data/providers/vercel-ai-gateway.json"),
    include_str!("../data/providers/xai.json"),
    include_str!("../data/providers/xiaomi-token-plan-ams.json"),
    include_str!("../data/providers/xiaomi-token-plan-cn.json"),
    include_str!("../data/providers/xiaomi-token-plan-sgp.json"),
    include_str!("../data/providers/xiaomi.json"),
    include_str!("../data/providers/zai-coding-cn.json"),
    include_str!("../data/providers/zai.json"),
];

/// Provider IDs that Pi renamed, with their current IDs. KISS still accepts
/// the old IDs in commands, settings, `models.json`, and saved logins.
pub(crate) const RENAMED_PROVIDER_IDS: &[(&str, &str)] = &[("azure-openai-responses", "azure")];

/// The current ID of a provider that Pi renamed, otherwise `provider`.
pub fn canonical_provider_id(provider: &str) -> &str {
    RENAMED_PROVIDER_IDS
        .iter()
        .find(|(old, _)| *old == provider)
        .map_or(provider, |(_, new)| new)
}

pub const BUILTIN_PROVIDER_IDS: &[&str] = &[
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
    "google",
    "google-ai-ultra",
    "google-vertex",
    "groq",
    "huggingface",
    "kimi-coding",
    "meta",
    "minimax",
    "minimax-cn",
    "mistral",
    "moonshotai",
    "moonshotai-cn",
    "nvidia",
    "openai",
    "openai-codex",
    "opencode",
    "opencode-go",
    "openrouter",
    "qwen-token-plan",
    "qwen-token-plan-cn",
    "qwen-token-plan-individual",
    "qwen-token-plan-individual-cn",
    "radius",
    "snowflake-cortex",
    "together",
    "vercel-ai-gateway",
    "xai",
    "xiaomi",
    "xiaomi-token-plan-ams",
    "xiaomi-token-plan-cn",
    "xiaomi-token-plan-sgp",
    "zai",
    "zai-coding-cn",
];

/// Pi's default chat model per provider, from `defaultModelPerProvider` in
/// Pi's `packages/coding-agent/src/core/model-resolver.ts` (v1.9.0).
const PI_DEFAULT_MODELS: &[(&str, &str)] = &[
    ("amazon-bedrock", "us.anthropic.claude-opus-5-5"),
    ("ant-ling", "Ling-3.1-flash"),
    ("anthropic", "claude-opus-5-5"),
    ("openai", "gpt-6.2-sol"),
    ("azure", "gpt-6.2-sol"),
    ("openai-codex", "gpt-6.2-sol"),
    ("radius", "deepseek-v4.1-flash"),
    ("nvidia", "nvidia/nemotron-3.5-super-vl-120b-a12b"),
    ("deepseek", "deepseek-v4-pro"),
    ("google", "gemini-4-argon"),
    ("google-ai-ultra", "gemini-4-hydrogen"),
    ("google-vertex", "gemini-4-argon"),
    ("github-copilot", "gpt-6.1-sol"),
    ("openrouter", "moonshotai/kimi-k2.7-code"),
    ("vercel-ai-gateway", "zai/glm-5.3"),
    ("xai", "grok-4.7"),
    ("groq", "openai/gpt-oss-120b"),
    ("cerebras", "gpt-oss-120b"),
    ("zai", "glm-5.3"),
    ("zai-coding-cn", "glm-5.3"),
    ("mistral", "mistral-medium-latest"),
    ("minimax", "MiniMax-M3"),
    ("minimax-cn", "MiniMax-M3"),
    ("moonshotai", "kimi-k2.7-code"),
    ("moonshotai-cn", "kimi-k2.7-code"),
    ("huggingface", "moonshotai/Kimi-K2.7-Code"),
    ("fireworks", "accounts/fireworks/models/kimi-k3"),
    ("together", "moonshotai/Kimi-K3"),
    ("baseten", "zai-org/GLM-5.3"),
    ("opencode", "kimi-k3.1-pro"),
    ("opencode-go", "kimi-k3.1-pro"),
    ("kimi-coding", "kimi-for-coding"),
    ("meta", "muse-spark-1.3"),
    ("cloudflare-workers-ai", "@cf/zai-org/glm-5.3"),
    ("cloudflare-ai-gateway", "workers-ai/@cf/zai-org/glm-5.3"),
    ("qwen-token-plan", "qwen3.8-max"),
    ("qwen-token-plan-cn", "qwen3.8-max"),
    ("qwen-token-plan-individual", "qwen3.8-max"),
    ("qwen-token-plan-individual-cn", "qwen3.8-max"),
    ("xiaomi", "mimo-v2.6-pro"),
    ("xiaomi-token-plan-cn", "mimo-v2.6-pro"),
    ("xiaomi-token-plan-ams", "mimo-v2.6-pro"),
    ("xiaomi-token-plan-sgp", "mimo-v2.6-pro"),
];

/// Pi's preferred partner providers, most preferred first. Provider lists
/// show them first and mark them with `✦`.
pub const PREFERRED_PROVIDER_IDS: &[&str] = &["radius", "openrouter"];

/// Orders provider IDs: preferred partners first, in their order, then the
/// others alphabetically.
pub fn sort_providers<S: AsRef<str>>(providers: &mut [S]) {
    let rank = |id: &str| {
        PREFERRED_PROVIDER_IDS
            .iter()
            .position(|preferred| *preferred == id)
            .unwrap_or(PREFERRED_PROVIDER_IDS.len())
    };
    providers.sort_by(|a, b| {
        let (a, b) = (a.as_ref(), b.as_ref());
        rank(a).cmp(&rank(b)).then_with(|| a.cmp(b))
    });
}

#[derive(Debug, Deserialize)]
struct CatalogFile {
    providers: BTreeMap<String, CatalogProvider>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CatalogProvider {
    base_url: String,
    api: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    api_key: Option<String>,
    #[serde(default)]
    auth_provider: Option<String>,
    #[serde(default)]
    compat: Option<OpenAICompat>,
    #[serde(default)]
    headers: BTreeMap<String, String>,
    #[serde(default)]
    models: Vec<CatalogModel>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CatalogModel {
    id: String,
    #[serde(default)]
    api: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    reasoning: Option<bool>,
    #[serde(default)]
    input: Option<Vec<String>>,
    #[serde(default)]
    context_window: Option<u64>,
    #[serde(default)]
    max_tokens: Option<u64>,
    #[serde(default)]
    cost: Option<ModelCost>,
    #[serde(default)]
    prompt_cache: Option<PromptCache>,
    #[serde(default)]
    compat: Option<OpenAICompat>,
    #[serde(default)]
    thinking_level_map: BTreeMap<String, Option<String>>,
    #[serde(default)]
    sampling_params: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    sampling_params_by_thinking_level: BTreeMap<String, BTreeMap<String, serde_json::Value>>,
    #[serde(default)]
    base_url: Option<String>,
    #[serde(default)]
    headers: BTreeMap<String, String>,
}

/// One entry of a generated provider file: a model and its operation.
/// The operation is the entry's `type`, which `Model` does not have.
struct CatalogEntry {
    /// False for an image or classifier entry.
    is_chat: bool,
    model: Model,
}

impl<'de> Deserialize<'de> for CatalogEntry {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::{DeserializeSeed, MapAccess, Visitor};
        use std::borrow::Cow;

        struct Key;
        impl<'de> Visitor<'de> for Key {
            type Value = Cow<'de, str>;
            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a field name")
            }
            fn visit_borrowed_str<E>(self, key: &'de str) -> Result<Self::Value, E> {
                Ok(Cow::Borrowed(key))
            }
            fn visit_str<E>(self, key: &str) -> Result<Self::Value, E> {
                Ok(Cow::Owned(key.to_owned()))
            }
        }
        impl<'de> DeserializeSeed<'de> for Key {
            type Value = Cow<'de, str>;
            fn deserialize<D: serde::Deserializer<'de>>(
                self,
                deserializer: D,
            ) -> Result<Self::Value, D::Error> {
                deserializer.deserialize_str(self)
            }
        }

        /// Gives `Model` every field of the entry except `type`.
        struct WithoutType<'a, A> {
            map: A,
            kind: &'a mut Option<String>,
        }
        impl<'de, A: MapAccess<'de>> MapAccess<'de> for WithoutType<'_, A> {
            type Error = A::Error;
            fn next_key_seed<K: DeserializeSeed<'de>>(
                &mut self,
                seed: K,
            ) -> Result<Option<K::Value>, A::Error> {
                loop {
                    let Some(key) = self.map.next_key_seed(Key)? else {
                        return Ok(None);
                    };
                    if key == "type" {
                        *self.kind = Some(self.map.next_value()?);
                        continue;
                    }
                    let key = serde::de::value::CowStrDeserializer::new(key);
                    return seed.deserialize(key).map(Some);
                }
            }
            fn next_value_seed<V: DeserializeSeed<'de>>(
                &mut self,
                seed: V,
            ) -> Result<V::Value, A::Error> {
                self.map.next_value_seed(seed)
            }
        }

        struct Entry;
        impl<'de> Visitor<'de> for Entry {
            type Value = CatalogEntry;
            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a catalog entry")
            }
            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<CatalogEntry, A::Error> {
                let mut kind = None;
                let fields = WithoutType {
                    map,
                    kind: &mut kind,
                };
                let model =
                    Model::deserialize(serde::de::value::MapAccessDeserializer::new(fields))?;
                Ok(CatalogEntry {
                    is_chat: kind.is_none_or(|kind| kind == "chat"),
                    model,
                })
            }
        }
        deserializer.deserialize_map(Entry)
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RadiusGatewayConfig {
    base_url: String,
    models: Vec<RadiusGatewayModel>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RadiusGatewayModel {
    id: String,
    name: String,
    reasoning: bool,
    input: Vec<String>,
    cost: ModelCost,
    context_window: u64,
    max_tokens: u64,
}

#[derive(Debug, Deserialize)]
struct DatabricksModelServicesPage {
    #[serde(default)]
    model_services: Vec<DatabricksModelService>,
    #[serde(default)]
    next_page_token: Option<String>,
}

#[derive(Debug, Deserialize)]
struct DatabricksModelService {
    name: String,
}

#[derive(Debug, Clone)]
pub struct Registry {
    models: Vec<Model>,
    /// The position in `models` of each provider and model ID, keyed by the
    /// hash of the pair. The names are in `models` already, so the index
    /// does not keep a second copy of them.
    model_indices: HashMap<u64, usize>,
    index_hasher: std::hash::RandomState,
    manually_configured_providers: BTreeSet<String>,
    /// Placeholder API keys declared in models.json (e.g. "ollama").
    pub declared_keys: BTreeMap<String, String>,
    auth_providers: BTreeMap<String, String>,
    /// What `load` could not read and ignored, for the caller to show.
    pub problems: Vec<String>,
}

impl Registry {
    /// Load built-ins plus the user overlay file if present.
    pub fn load(custom_path: Option<&Path>) -> Registry {
        let mut registry = Self::from_builtin();
        let overlay = custom_path
            .map(|p| p.to_path_buf())
            .or_else(|| crate::provider_config::catalog_path().ok());
        if let Some(path) = overlay
            && let Ok(text) = std::fs::read_to_string(&path)
            && let Err(err) = registry.merge_catalog(&text)
        {
            registry.problems.push(format!(
                "kiss ignores {} because it is not valid: {err:#}. Correct the file and restart kiss.",
                path.display()
            ));
        }
        if let Some(model_ids) = crate::auth::stored_oauth_model_ids("github-copilot") {
            registry.retain_provider_models("github-copilot", &model_ids);
        }
        registry
    }

    pub fn from_builtin() -> Registry {
        let mut r = Registry {
            models: Vec::new(),
            model_indices: HashMap::new(),
            index_hasher: Default::default(),
            manually_configured_providers: BTreeSet::new(),
            declared_keys: BTreeMap::new(),
            auth_providers: BTreeMap::new(),
            problems: Vec::new(),
        };
        r.merge_builtins();
        r
    }

    /// The providers whose model list comes from the signed-in account, so
    /// [`Registry::refresh_dynamic`] must fetch it after a login.
    pub const DYNAMIC_PROVIDERS: [&str; 3] = ["radius", "cursor", "databricks-unity-gateway"];

    pub fn is_dynamic(provider: &str) -> bool {
        Self::DYNAMIC_PROVIDERS.contains(&provider)
    }

    /// Fetch the account-specific model lists of the providers that
    /// `selected` names (Radius, Cursor and Databricks Unity Gateway list
    /// models per account). A failed fetch keeps the built-in list and is
    /// returned as a warning for the caller to show.
    pub async fn refresh_dynamic(&mut self, selected: impl Fn(&str) -> bool) -> Vec<String> {
        let mut warnings = Vec::new();
        if selected("radius")
            && let Err(error) = self.refresh_radius().await
        {
            warnings.push(format!("could not refresh Radius models: {error:#}"));
        }
        if selected("cursor")
            && let Err(error) = self.refresh_cursor().await
        {
            warnings.push(format!("could not refresh Cursor models: {error:#}"));
        }
        if selected("databricks-unity-gateway")
            && let Err(error) = self.refresh_databricks_unity_gateway().await
        {
            warnings.push(format!(
                "could not refresh Databricks Unity Gateway models: {error:#}"
            ));
        }
        warnings
    }

    /// Load Radius's authenticated, dynamic model catalog when a Radius
    /// credential is available. Radius has no static models in Pi.
    async fn refresh_radius(&mut self) -> Result<()> {
        let Some(api_key) =
            crate::auth::resolve_api_key_async("radius", &self.declared_keys).await?
        else {
            return Ok(());
        };
        let gateway =
            std::env::var("RADIUS_GATEWAY").unwrap_or_else(|_| "https://radius.pi.dev".into());
        self.refresh_radius_from(&gateway, &api_key).await
    }

    /// Load Cursor's authenticated account model catalog. Keep the current
    /// catalog if discovery fails, and let the caller report the error.
    async fn refresh_cursor(&mut self) -> Result<()> {
        let Some(access_token) =
            crate::auth::resolve_api_key_async("cursor", &self.declared_keys).await?
        else {
            return Ok(());
        };
        let models = crate::api::cursor::discover_models(&access_token).await?;
        let model_ids = models
            .iter()
            .map(|model| model.id.clone())
            .collect::<Vec<_>>();
        self.retain_provider_models("cursor", &model_ids);
        for model in models {
            self.upsert(model);
        }
        Ok(())
    }

    /// Load all built-in model services visible in a Databricks workspace.
    /// The embedded models remain available when discovery cannot run.
    async fn refresh_databricks_unity_gateway(&mut self) -> Result<()> {
        let Some(workspace) =
            crate::auth::provider_env("databricks-unity-gateway", "DATABRICKS_HOST")
        else {
            return Ok(());
        };
        let Some(token) =
            crate::auth::resolve_api_key_async("databricks-unity-gateway", &self.declared_keys)
                .await?
        else {
            return Ok(());
        };
        self.refresh_databricks_unity_gateway_from(&workspace, &token)
            .await
    }

    async fn refresh_databricks_unity_gateway_from(
        &mut self,
        workspace: &str,
        token: &str,
    ) -> Result<()> {
        let workspace = workspace.trim_end_matches('/');
        let mut page_token: Option<String> = None;
        let mut seen_page_tokens = BTreeSet::new();
        let mut model_ids = BTreeSet::new();
        for _ in 0..100 {
            let mut url = url::Url::parse(&format!(
                "{workspace}/api/2.1/unity-catalog/model-services"
            ))
            .with_context(|| {
                format!(
                    "the Databricks workspace URL '{workspace}' is invalid. Use an HTTP or HTTPS workspace root and retry login"
                )
            })?;
            url.query_pairs_mut()
                .append_pair("parent", "schemas/system.ai")
                .append_pair("page_size", "100");
            if let Some(token) = page_token.as_deref() {
                url.query_pairs_mut().append_pair("page_token", token);
            }
            let response = crate::stream::http_client()
                .get(url.clone())
                .bearer_auth(token)
                .header("accept", "application/json")
                .send()
                .await
                .with_context(|| format!("request Databricks model services from {url}"))?;
            let status = response.status();
            if !status.is_success() {
                let body = response.text().await.unwrap_or_default();
                anyhow::bail!(
                    "Databricks model discovery returned HTTP {status}: {}. Verify the token has USE CATALOG on system plus USE SCHEMA and EXECUTE on system.ai, then retry",
                    crate::truncate_err(&body)
                );
            }
            let page: DatabricksModelServicesPage = response
                .json()
                .await
                .context("parse the Databricks model-services response")?;
            for service in page.model_services {
                let id = service.name.trim().trim_prefix("model-services/");
                if id.starts_with("system.ai.") {
                    model_ids.insert(id.to_string());
                }
            }
            page_token = page.next_page_token.filter(|value| !value.is_empty());
            match page_token.as_ref() {
                Some(token) if !seen_page_tokens.insert(token.clone()) => anyhow::bail!(
                    "Databricks model discovery repeated page token '{token}'. Retry after the workspace model catalog is stable"
                ),
                Some(_) => {}
                None => break,
            }
        }
        if page_token.is_some() {
            anyhow::bail!(
                "Databricks model discovery returned more than 100 pages. Reduce the visible system.ai model services or use a custom model entry"
            );
        }
        if model_ids.is_empty() {
            anyhow::bail!(
                "Databricks model discovery returned no system.ai model services. Grant USE CATALOG on system plus USE SCHEMA and EXECUTE on system.ai, then retry"
            );
        }

        let model_ids = model_ids.into_iter().collect::<Vec<_>>();
        self.retain_provider_models("databricks-unity-gateway", &model_ids);
        for id in model_ids {
            let lower = id.to_ascii_lowercase();
            let (api, base_url, input, context_window, headers) = if lower.contains("claude-") {
                (
                    "anthropic-messages",
                    format!("{workspace}/ai-gateway/anthropic"),
                    vec!["text".into(), "image".into()],
                    200_000,
                    BTreeMap::from([("x-databricks-use-coding-agent-mode".into(), "true".into())]),
                )
            } else if lower.contains("gemini-") {
                (
                    "google-generative-ai",
                    format!("{workspace}/ai-gateway/gemini/v1beta"),
                    vec!["text".into(), "image".into()],
                    1_000_000,
                    BTreeMap::new(),
                )
            } else {
                (
                    "openai-responses",
                    format!("{workspace}/ai-gateway/codex/v1"),
                    if lower.contains("gpt-") {
                        vec!["text".into(), "image".into()]
                    } else {
                        vec!["text".into()]
                    },
                    128_000,
                    BTreeMap::new(),
                )
            };
            self.upsert(Model {
                name: format!("Databricks {id}"),
                id,
                api: api.into(),
                provider: "databricks-unity-gateway".into(),
                base_url,
                reasoning: true,
                input,
                cost: ModelCost::default(),
                prompt_cache: None,
                context_window,
                max_tokens: 16_384,
                compat: None,
                sampling_params: Default::default(),
                sampling_params_by_thinking_level: Default::default(),
                thinking_level_map: BTreeMap::new(),
                headers,
            });
        }
        Ok(())
    }

    async fn refresh_radius_from(&mut self, gateway: &str, api_key: &str) -> Result<()> {
        let url = format!("{}/v1/config", gateway.trim_end_matches('/'));
        let response = crate::stream::http_client()
            .get(&url)
            .bearer_auth(api_key)
            .header("accept", "application/json")
            .send()
            .await
            .with_context(|| format!("request Radius config from {url}"))?;
        let status = response.status();
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            anyhow::bail!(
                "Radius config returned HTTP {status}: {}",
                crate::truncate_err(&body)
            );
        }
        let config: RadiusGatewayConfig = response
            .json()
            .await
            .context("parse Radius gateway config")?;
        self.merge_radius_config(config);
        Ok(())
    }

    fn merge_radius_config(&mut self, config: RadiusGatewayConfig) {
        for model in config.models {
            self.upsert(Model {
                id: model.id,
                name: model.name,
                api: "pi-messages".into(),
                provider: "radius".into(),
                base_url: config.base_url.clone(),
                reasoning: model.reasoning,
                input: model.input,
                cost: model.cost,
                prompt_cache: None,
                context_window: model.context_window,
                max_tokens: model.max_tokens,
                compat: None,
                sampling_params: Default::default(),
                sampling_params_by_thinking_level: Default::default(),
                thinking_level_map: BTreeMap::new(),
                headers: BTreeMap::new(),
            });
        }
    }

    fn merge_builtins(&mut self) {
        for catalog in BUILTIN_PROVIDER_CATALOGS {
            self.merge_generated_catalog(catalog)
                .expect("embedded Pi provider catalog must parse");
        }
    }

    fn merge_generated_catalog(&mut self, text: &str) -> Result<()> {
        // Read each model straight from the text. A generic JSON tree of the
        // whole file takes longer to build than the models, and leaves freed
        // memory scattered between them. The direct reader fails on an
        // entry that is not a chat model and does not have a model's shape,
        // so such a file goes through the generic tree instead.
        if let Ok(catalog) =
            serde_json::from_str::<BTreeMap<String, BTreeMap<String, CatalogEntry>>>(text)
        {
            for models in catalog.into_values() {
                for entry in models.into_values() {
                    if entry.is_chat {
                        self.merge_generated_model(entry.model);
                    }
                }
            }
            return Ok(());
        }
        let catalog: BTreeMap<String, BTreeMap<String, serde_json::Value>> =
            serde_json::from_str(text).context("parse generated Pi model catalog")?;
        for models in catalog.into_values() {
            for (key, value) in models {
                // Pi v0.99 uses operation-prefixed keys. Keep image and
                // classifier entries out of the chat model registry.
                if value
                    .get("type")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|kind| kind != "chat")
                {
                    continue;
                }
                let model: Model = serde_json::from_value(value)
                    .with_context(|| format!("parse chat model {key}"))?;
                self.merge_generated_model(model);
            }
        }
        Ok(())
    }

    fn merge_generated_model(&mut self, mut model: Model) {
        // Mistral models also support its OpenAI-compatible chat API.
        // The native Conversations API is not needed by this harness.
        if model.api == "mistral-conversations" {
            model.api = "openai-completions".into();
            model.base_url = "https://api.mistral.ai/v1".into();
            if !model.thinking_level_map.is_empty() {
                model
                    .compat
                    .get_or_insert_default()
                    .supports_reasoning_effort = Some(true);
            }
        }
        expand_environment_placeholders(&model.provider, &mut model.base_url);
        self.upsert(model);
    }

    fn index_key(&self, provider: &str, id: &str) -> u64 {
        use std::hash::BuildHasher as _;
        self.index_hasher.hash_one((provider, id))
    }

    fn upsert(&mut self, model: Model) {
        let key = self.index_key(&model.provider, &model.id);
        let same = |other: &Model| other.provider == model.provider && other.id == model.id;
        match self.model_indices.get(&key) {
            Some(&index) if same(&self.models[index]) => self.models[index] = model,
            // Two different models have one hash. The index keeps the first;
            // the other is found by a scan.
            Some(_) => match self.models.iter().position(same) {
                Some(index) => self.models[index] = model,
                None => self.models.push(model),
            },
            None => {
                self.model_indices.insert(key, self.models.len());
                self.models.push(model);
            }
        }
    }

    fn retain_provider_models(&mut self, provider: &str, model_ids: &[String]) {
        let model_ids = model_ids
            .iter()
            .map(String::as_str)
            .collect::<std::collections::HashSet<_>>();
        self.models
            .retain(|model| model.provider != provider || model_ids.contains(model.id.as_str()));
        self.model_indices.clear();
        for (index, model) in self.models.iter().enumerate() {
            let key = self.index_key(&model.provider, &model.id);
            // On a shared hash the index keeps the first model, as `upsert` does.
            self.model_indices.entry(key).or_insert(index);
        }
    }

    fn merge_catalog(&mut self, text: &str) -> Result<()> {
        let catalog: CatalogFile = serde_json::from_str(text).context("parse model catalog")?;
        for (provider_id, mut provider) in catalog.providers {
            let provider_id = canonical_provider_id(&provider_id).to_owned();
            provider.auth_provider = provider
                .auth_provider
                .map(|id| canonical_provider_id(&id).to_owned());
            self.manually_configured_providers
                .insert(provider_id.clone());
            if let Some(key) = &provider.api_key {
                self.declared_keys.insert(provider_id.clone(), key.clone());
            }
            if let Some(auth_provider) = &provider.auth_provider {
                self.auth_providers
                    .insert(provider_id.clone(), auth_provider.clone());
            }
            for m in provider.models {
                let model = Model {
                    id: m.id.clone(),
                    name: m.name.or_else(|| provider.name.clone()).unwrap_or_default(),
                    api: m.api.unwrap_or_else(|| provider.api.clone()),
                    provider: provider_id.clone(),
                    base_url: m.base_url.unwrap_or_else(|| provider.base_url.clone()),
                    reasoning: m.reasoning.unwrap_or(false),
                    input: m.input.unwrap_or_else(|| vec!["text".into()]),
                    cost: m.cost.unwrap_or_default(),
                    prompt_cache: m.prompt_cache,
                    context_window: m.context_window.unwrap_or(128_000),
                    max_tokens: m.max_tokens.unwrap_or(16_384),
                    compat: match (provider.compat.clone(), m.compat) {
                        (Some(base), Some(overrides)) => Some(base.overlay(overrides)),
                        (base, overrides) => overrides.or(base),
                    },
                    thinking_level_map: m.thinking_level_map,
                    sampling_params: m.sampling_params,
                    sampling_params_by_thinking_level: m.sampling_params_by_thinking_level,
                    headers: if m.headers.is_empty() {
                        provider.headers.clone()
                    } else {
                        let mut headers = provider.headers.clone();
                        headers.extend(m.headers);
                        headers
                    },
                };
                // Overlay entries replace built-ins with the same provider/id.
                self.upsert(model);
            }
        }
        Ok(())
    }

    pub fn all(&self) -> &[Model] {
        &self.models
    }

    /// Models from providers that the user configured or can authenticate.
    /// The index is the model's position in `all()`.
    pub fn available_models(&self) -> Vec<(usize, &Model)> {
        let authenticated: BTreeSet<String> = self
            .models
            .iter()
            .map(|model| self.credential_provider(&model.provider))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .filter(|provider| self.signed_in(provider))
            .map(str::to_owned)
            .collect();
        self.available_models_for(&authenticated)
    }

    fn available_models_for(&self, authenticated: &BTreeSet<String>) -> Vec<(usize, &Model)> {
        self.models
            .iter()
            .enumerate()
            .filter(|(_, model)| {
                self.manually_configured_providers.contains(&model.provider)
                    || authenticated.contains(self.credential_provider(&model.provider))
            })
            .collect()
    }

    /// The model to use for `provider` when none is named: Pi's default for
    /// the provider, otherwise the provider's first catalog model.
    pub fn provider_default(&self, provider: &str) -> Option<Model> {
        let preferred = PI_DEFAULT_MODELS
            .iter()
            .find(|(id, _)| *id == provider)
            .map(|(_, model)| *model);
        preferred
            .and_then(|id| self.resolve(id, Some(provider)).map(|(model, _)| model))
            .or_else(|| {
                self.all()
                    .iter()
                    .find(|model| model.provider == provider)
                    .cloned()
            })
    }

    /// Whether requests for `provider` can authenticate without asking the
    /// user: a saved or environment credential, a key declared in
    /// models.json, or a login that gets its token at request time.
    pub fn signed_in(&self, provider: &str) -> bool {
        crate::auth::is_signed_in_local(self.credential_provider(provider), &self.declared_keys)
    }

    /// Provider whose credentials authenticate requests for `provider`.
    pub fn credential_provider<'a>(&'a self, provider: &'a str) -> &'a str {
        self.auth_providers
            .get(provider)
            .map(String::as_str)
            .unwrap_or(provider)
    }

    /// Resolve a model pattern: `provider/id`, exact id, then case-insensitive
    /// substring. An optional `:<thinking>` suffix selects a thinking level.
    pub fn resolve(
        &self,
        pattern: &str,
        provider: Option<&str>,
    ) -> Option<(Model, Option<ThinkingLevel>)> {
        let (pattern, thinking) = split_thinking_suffix(pattern);
        let provider = provider.map(canonical_provider_id);
        // A model ID can contain another provider's name (for example
        // Together's moonshotai/Kimi-K3). Resolve exact scoped IDs first.
        if let Some(provider) = provider
            && let Some(model) = self
                .models
                .iter()
                .find(|model| model.provider == provider && model.id == pattern)
        {
            return Some((model.clone(), thinking));
        }
        // Provider IDs can contain `/`, such as URL-derived llama.cpp IDs, so
        // the longest known provider prefix wins.
        let (provider, pattern) = self
            .models
            .iter()
            .map(|m| m.provider.as_str())
            .chain(RENAMED_PROVIDER_IDS.iter().map(|(old, _)| *old))
            .filter(|p| {
                pattern.as_bytes().get(p.len()) == Some(&b'/')
                    && pattern
                        .get(..p.len())
                        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(p))
            })
            .max_by_key(|p| p.len())
            .map_or((provider, pattern), |p| {
                (Some(canonical_provider_id(p)), &pattern[p.len() + 1..])
            });
        let candidates: Vec<&Model> = self
            .models
            .iter()
            .filter(|m| provider.is_none_or(|p| m.provider == p))
            .collect();
        let exact: Vec<&&Model> = candidates.iter().filter(|m| m.id == pattern).collect();
        // Several providers can offer one ID. Catalog order must not choose a
        // provider the user cannot authenticate.
        let exact = if exact.len() > 1 {
            exact
                .iter()
                .find(|m| self.signed_in(&m.provider))
                .or(exact.first())
                .copied()
        } else {
            exact.first().copied()
        };
        let found = exact
            .or_else(|| {
                let lower = pattern.to_lowercase();
                candidates.iter().find(|m| {
                    m.id.to_lowercase().contains(&lower) || m.name.to_lowercase().contains(&lower)
                })
            })
            .map(|m| (*m).clone());
        found.map(|m| (m, thinking))
    }

    /// Match models against comma-separated glob-ish patterns (`claude-*`).
    pub fn match_patterns(&self, patterns: &[String]) -> Vec<Model> {
        // Prepare each pattern once and lower each model name once. Thirty
        // patterns against the whole catalog are about 110,000 comparisons
        // at each start. Lowering both sides and setting up a substring
        // search inside each comparison took about 10 ms.
        let patterns: Vec<LoweredPattern> = patterns
            .iter()
            .map(|pattern| match pattern.trim().split_once('/') {
                Some((provider, rest)) => format!("{}/{rest}", canonical_provider_id(provider)),
                None => pattern.trim().to_owned(),
            })
            .map(|pattern| LoweredPattern::new(&pattern))
            .collect();
        if patterns.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut scoped = String::new();
        for m in &self.models {
            let id = m.id.to_lowercase();
            scoped.clear();
            scoped.push_str(&m.provider);
            scoped.push('/');
            scoped.push_str(&m.id);
            let scoped = scoped.to_lowercase();
            if patterns
                .iter()
                .any(|pattern| pattern.matches(&id) || pattern.matches(&scoped))
            {
                out.push(m.clone());
            }
        }
        out
    }
}

/// A simple `*` glob that ignores case, prepared for many comparisons.
struct LoweredPattern {
    /// The text between the `*` characters, in lower case.
    parts: Vec<(String, memchr::memmem::Finder<'static>)>,
}

impl LoweredPattern {
    fn new(pattern: &str) -> Self {
        Self {
            parts: pattern
                .to_lowercase()
                .split('*')
                .map(|part| {
                    let finder = memchr::memmem::Finder::new(part).into_owned();
                    (part.to_owned(), finder)
                })
                .collect(),
        }
    }

    /// `value` must be in lower case.
    fn matches(&self, value: &str) -> bool {
        let value = value.as_bytes();
        if let [(_, whole)] = self.parts.as_slice() {
            return whole.find(value).is_some();
        }
        let mut pos = 0usize;
        for (i, (part, finder)) in self.parts.iter().enumerate() {
            if part.is_empty() {
                continue;
            }
            match finder.find(&value[pos..]) {
                Some(found) => {
                    if i == 0 && found != 0 {
                        return false;
                    }
                    pos += found + part.len();
                }
                None => return false,
            }
        }
        self.parts
            .last()
            .is_none_or(|(last, _)| value.ends_with(last.as_bytes()))
    }
}

fn expand_environment_placeholders(provider: &str, value: &mut String) {
    for (placeholder, variable) in [
        ("{CLOUDFLARE_ACCOUNT_ID}", "CLOUDFLARE_ACCOUNT_ID"),
        ("{CLOUDFLARE_GATEWAY_ID}", "CLOUDFLARE_GATEWAY_ID"),
        ("{DATABRICKS_HOST}", "DATABRICKS_HOST"),
        ("{SNOWFLAKE_CORTEX_BASE_URL}", "SNOWFLAKE_CORTEX_BASE_URL"),
        ("{location}", "GOOGLE_CLOUD_LOCATION"),
    ] {
        if value.contains(placeholder)
            && let Some(replacement) = crate::auth::provider_env(provider, variable)
        {
            *value = value.replace(placeholder, replacement.trim_end_matches('/'));
        }
    }
}

fn split_thinking_suffix(pattern: &str) -> (&str, Option<ThinkingLevel>) {
    if let Some((head, tail)) = pattern.rsplit_once(':')
        && let Some(level) = ThinkingLevel::parse(tail)
    {
        return (head, Some(level));
    }
    (pattern, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::TcpListener;

    /// The catalog parser reads each model from its own text. This test
    /// reads the same files through a generic JSON tree, as the parser did
    /// before, and expects the same models in the same order.
    #[test]
    fn the_catalog_parser_matches_a_generic_json_parse() {
        let mut expected = Registry {
            models: Vec::new(),
            model_indices: HashMap::new(),
            index_hasher: Default::default(),
            manually_configured_providers: BTreeSet::new(),
            declared_keys: BTreeMap::new(),
            auth_providers: BTreeMap::new(),
            problems: Vec::new(),
        };
        for text in BUILTIN_PROVIDER_CATALOGS {
            let catalog: BTreeMap<String, BTreeMap<String, serde_json::Value>> =
                serde_json::from_str(text).unwrap();
            for models in catalog.into_values() {
                for value in models.into_values() {
                    if value
                        .get("type")
                        .and_then(serde_json::Value::as_str)
                        .is_some_and(|kind| kind != "chat")
                    {
                        continue;
                    }
                    let mut model: Model = serde_json::from_value(value).unwrap();
                    if model.api == "mistral-conversations" {
                        model.api = "openai-completions".into();
                        model.base_url = "https://api.mistral.ai/v1".into();
                        if !model.thinking_level_map.is_empty() {
                            model
                                .compat
                                .get_or_insert_default()
                                .supports_reasoning_effort = Some(true);
                        }
                    }
                    expand_environment_placeholders(&model.provider, &mut model.base_url);
                    expected.upsert(model);
                }
            }
        }
        // Every built-in file must take the direct reader. If one stops,
        // start-up is slower: give the new entry a model's shape.
        for text in BUILTIN_PROVIDER_CATALOGS {
            let direct =
                serde_json::from_str::<BTreeMap<String, BTreeMap<String, CatalogEntry>>>(text);
            assert!(direct.is_ok(), "{:?}", direct.err());
        }
        let registry = Registry::from_builtin();
        assert_eq!(registry.all().len(), expected.all().len());
        for (index, (actual, expected)) in registry.all().iter().zip(expected.all()).enumerate() {
            assert_eq!(actual, expected, "model {index}");
        }
        assert_eq!(registry.model_indices.len(), registry.all().len());
    }

    #[test]
    #[ignore = "release-mode performance benchmark"]
    fn benchmark_performance_registry_load() {
        kiss_bench::measure("registry_builtin", 15, 5, "builtin_catalog", || {
            Registry::from_builtin().all().len()
        });
    }

    #[test]
    fn builtin_catalog_loads() {
        let r = Registry::from_builtin();
        assert!(r.all().len() > 1_000);
        assert!(r.all().iter().any(|m| m.provider == "anthropic"));
        assert!(r.all().iter().any(|m| m.provider == "openai"));
        assert!(r.all().iter().any(|m| m.provider == "google"));
        assert!(r.all().iter().any(|m| m.provider == "openai-codex"));
        let providers: std::collections::BTreeSet<_> = r
            .all()
            .iter()
            .map(|model| model.provider.as_str())
            .collect();
        for provider in BUILTIN_PROVIDER_IDS {
            assert!(providers.contains(provider), "missing provider {provider}");
        }
        let unsupported: std::collections::BTreeSet<_> = r
            .all()
            .iter()
            .map(|model| model.api.as_str())
            .filter(|api| {
                !matches!(
                    *api,
                    "anthropic-messages"
                        | "bedrock-converse-stream"
                        | "cursor-agent"
                        | "google-generative-ai"
                        | "google-interactions"
                        | "google-vertex"
                        | "openai-completions"
                        | "openai-responses"
                        | "openai-codex-responses"
                        | "azure-openai-responses"
                        | "pi-messages"
                )
            })
            .collect();
        assert!(unsupported.is_empty(), "unsupported APIs: {unsupported:?}");
    }

    #[test]
    fn pi_v1_5_catalog_changes_are_present() {
        let registry = Registry::from_builtin();
        for provider in ["openai", "azure", "openai-codex"] {
            let (terra, _) = registry
                .resolve(&format!("{provider}/gpt-6.1-terra"), None)
                .expect("GPT-6.1 Terra");
            assert_eq!(terra.provider, provider);
        }
        let (terra, _) = registry
            .resolve("openai-codex/gpt-6.1-terra", None)
            .unwrap();
        assert_eq!(terra.context_window, 500_000);
        let (kimi, _) = registry.resolve("kimi-coding/k3.1-pro", None).unwrap();
        assert_eq!(kimi.api, "openai-completions");
        let (alias, _) = registry
            .resolve("openrouter/~anthropic/claude-opus-latest", None)
            .expect("OpenRouter Claude alias");
        assert_eq!(alias.api, "anthropic-messages");
        let (zen, _) = registry.resolve("opencode/claude-opus-5-5", None).unwrap();
        assert_eq!(zen.base_url, "https://opencode.ai/inference/anthropic");
        assert!(registry.resolve("openai/gpt-realtime-2.1", None).is_none());
    }

    #[test]
    fn provider_ids_with_slashes_resolve_by_longest_prefix() {
        let mut registry = Registry::from_builtin();
        registry
            .merge_catalog(
                r#"{"providers":{"lan":{"baseUrl":"http://lan","api":"openai-completions","models":[{"id":"box/m1"}]},"lan/box":{"baseUrl":"http://box","api":"openai-completions","models":[{"id":"m1"}]}}}"#,
            )
            .unwrap();
        let (model, _) = registry.resolve("lan/box/m1", None).unwrap();
        assert_eq!(model.provider, "lan/box");
        let (model, _) = registry.resolve("LAN/box/m1", None).unwrap();
        assert_eq!(model.provider, "lan/box");
    }

    #[test]
    fn pi_default_models_are_in_the_catalog() {
        let registry = Registry::from_builtin();
        for (provider, id) in PI_DEFAULT_MODELS {
            assert_eq!(
                registry.provider_default(provider).map(|model| model.id),
                Some(id.to_string()),
                "{provider}"
            );
        }
    }

    #[test]
    fn pi_v1_5_2_catalog_changes_are_present() {
        let registry = Registry::from_builtin();
        let (fable, _) = registry
            .resolve("anthropic/claude-fable-5-2", None)
            .expect("Claude Fable 5.2");
        assert_eq!(fable.context_window, 1_000_000);
        assert!(
            registry
                .resolve("qwen-token-plan-individual-cn/qwen3.8-max", None)
                .is_some()
        );
        assert_eq!(
            crate::auth::env_var_names("qwen-token-plan-individual-cn"),
            [
                "QWEN_TOKEN_PLAN_INDIVIDUAL_CN_API_KEY",
                "QWEN_TOKEN_PLAN_CN_API_KEY"
            ]
        );
        let (sonnet, _) = registry.resolve("anthropic/claude-sonnet-5", None).unwrap();
        assert_eq!(sonnet.compat.unwrap().supports_temperature, Some(false));
    }

    #[test]
    fn partner_providers_sort_first() {
        let mut providers = vec!["zai", "openrouter", "anthropic", "radius"];
        sort_providers(&mut providers);
        assert_eq!(providers, ["radius", "openrouter", "anthropic", "zai"]);
    }

    #[test]
    fn pi_catalog_changes_are_present() {
        let registry = Registry::from_builtin();
        for provider in ["openai", "openai-codex"] {
            let (model, _) = registry
                .resolve(&format!("{provider}/gpt-6-astra"), None)
                .expect("GPT-6 Astra");
            assert_eq!(model.id, "gpt-6-astra");
            assert!(!model.cost.tiers.is_empty());
        }
        for provider in [
            "qwen-token-plan",
            "qwen-token-plan-cn",
            "qwen-token-plan-individual",
        ] {
            assert!(
                registry
                    .resolve(&format!("{provider}/qwen3.8-flash"), None)
                    .is_some(),
                "missing Qwen3.8 Flash for {provider}"
            );
        }
        assert!(registry.resolve("xai/grok-build-0.1", None).is_none());

        let (baseten, _) = registry
            .resolve("baseten/zai-org/GLM-5.2", None)
            .expect("Baseten GLM-5.2");
        assert!(!baseten.supports_images());

        let (fable, _) = registry
            .resolve("github-copilot/claude-fable-5", None)
            .expect("Copilot Claude Fable 5");
        assert_eq!(fable.api, "anthropic-messages");
        assert_eq!(
            fable
                .compat
                .as_ref()
                .and_then(|compat| compat.force_adaptive_thinking),
            Some(true)
        );

        let (managed, _) = registry
            .resolve("anthropic/claude-fable-5-1", None)
            .expect("Anthropic Claude Fable 5.1");
        assert_eq!(
            managed.map_thinking_level(ThinkingLevel::Off),
            ThinkingLevel::Minimal
        );

        let (cached, _) = registry
            .resolve("anthropic/claude-opus-4-8", None)
            .expect("Anthropic Claude Opus 4.8");
        assert_eq!(cached.prompt_cache.and_then(|cache| cache.short), Some(300));
        // Pi v1.9.1 retired Radius's `balanced` virtual model.
        assert!(registry.resolve("radius/balanced", None).is_none());
        assert!(
            registry
                .resolve("radius/deepseek-v4.1-flash", None)
                .is_some()
        );
        // Pi v1.10.0: GPT-6.3 Astra rejects reasoning effort none and minimal.
        let (astra, _) = registry
            .resolve("openai/gpt-6.3-astra", None)
            .expect("GPT-6.3 Astra");
        assert!(
            !astra
                .supported_thinking_levels()
                .contains(&ThinkingLevel::Off)
        );
        assert_eq!(
            astra.clamp_thinking_level(ThinkingLevel::Off),
            ThinkingLevel::Low
        );
        assert!(registry.resolve("openai-codex/gpt-5.4", None).is_none());

        // Pi v1.4.0 catalog changes.
        let (haiku, _) = registry
            .resolve("anthropic/claude-haiku-5-5", None)
            .expect("Claude Haiku 5.5");
        assert!(haiku.reasoning);
        assert!(
            registry
                .resolve("minimax/MiniMax-M3.1-Flash", None)
                .is_some()
        );
        let (foundry, _) = registry
            .resolve("azure/deepseek-v4-pro", None)
            .expect("Azure Foundry DeepSeek V4 Pro");
        assert_eq!(foundry.api, "openai-completions");
        let (kimi, _) = registry
            .resolve("kimi-coding/kimi-for-coding", None)
            .expect("Kimi For Coding");
        assert_eq!(kimi.api, "openai-completions");
        assert_eq!(kimi.base_url, "https://api.kimi.com/coding/v1");
        let (codex, _) = registry
            .resolve("openai-codex/gpt-6.1-sol", None)
            .expect("Codex GPT-6.1 Sol");
        assert_eq!(codex.context_window, 500_000);
        assert!(registry.resolve("openai-codex/gpt-5.5", None).is_none());
        assert!(
            registry
                .all()
                .iter()
                .all(|model| model.provider != "azure-openai-responses")
        );
        // The old Azure provider ID still selects Azure models.
        let (azure, _) = registry
            .resolve("azure-openai-responses/gpt-6.1-sol", None)
            .expect("old Azure provider ID");
        assert_eq!(azure.provider, "azure");
        let (azure, _) = registry
            .resolve("gpt-6.1-sol", Some("azure-openai-responses"))
            .expect("old Azure provider ID with --provider");
        assert_eq!(azure.provider, "azure");
        assert!(
            registry
                .match_patterns(&["azure-openai-responses/gpt-6.1-*".into()])
                .iter()
                .all(|model| model.provider == "azure")
        );
        assert!(
            !registry
                .match_patterns(&["azure-openai-responses/gpt-6.1-*".into()])
                .is_empty()
        );
        let mut overlay = Registry::from_builtin();
        overlay
            .merge_catalog(
                r#"{"providers":{"azure-openai-responses":{"baseUrl":"https://example.openai.azure.com/openai/v1","api":"azure-openai-responses","models":[{"id":"my-deployment"}]},"router":{"baseUrl":"http://localhost","api":"openai-completions","authProvider":"azure-openai-responses","models":[{"id":"routed"}]}}}"#,
            )
            .unwrap();
        assert_eq!(
            overlay
                .resolve("azure/my-deployment", None)
                .unwrap()
                .0
                .provider,
            "azure"
        );
        assert_eq!(overlay.credential_provider("router"), "azure");

        for model in [
            "openai/gpt-6.1-sol",
            "openai-codex/gpt-6.1-sol",
            "azure/gpt-6.1-sol",
            "anthropic/claude-sonnet-5-5",
            "anthropic/claude-opus-5-5",
            "openai/gpt-6-sol",
            "openai-codex/gpt-6-luna",
            "github-copilot/gpt-6-sol",
            "xai/grok-4.7",
            "meta/muse-spark-1.3",
        ] {
            assert!(registry.resolve(model, None).is_some(), "missing {model}");
        }
    }

    #[test]
    fn generated_catalog_keeps_chat_models_and_skips_other_operations() {
        let mut registry = Registry::from_builtin();
        let count = registry.all().len();
        registry
            .merge_generated_catalog(
                r#"{"api": {
            "classifier:classify": {"type":"classifier","id":"classify"},
            "image:paint": {"type":"image","id":"paint"},
            "unknown:future": {"type":"future","id":"future"}
        }}"#,
            )
            .unwrap();
        assert_eq!(registry.all().len(), count);
        // Non-chat entries need not have the fields of a chat model.
        assert!(
            registry
                .all()
                .iter()
                .all(|model| model.api != "typesafe-system-one")
        );
    }

    #[test]
    fn a_file_with_an_entry_of_another_shape_still_loads_its_chat_models() {
        let mut registry = Registry::from_builtin();
        let count = registry.all().len();
        // The image entry has no `api`, and its `type` is not its first key.
        registry
            .merge_generated_catalog(
                r#"{"openai-completions": {
            "chat:new": {"id":"new","type":"chat","api":"openai-completions","provider":"test","baseUrl":"https://example.test"},
            "chat:plain": {"id":"plain","api":"openai-completions","provider":"test","baseUrl":"https://example.test"},
            "image:paint": {"id":"paint","type":"image"}
        }}"#,
            )
            .unwrap();
        assert_eq!(registry.all().len(), count + 2);
        assert!(registry.resolve("test/new", None).is_some());
        assert!(registry.resolve("test/plain", None).is_some());
        let error = registry
            .merge_generated_catalog(r#"{"api": {"chat:broken": {"type":"chat","id":"broken"}}}"#)
            .unwrap_err();
        assert!(format!("{error:#}").starts_with("parse chat model chat:broken"));
    }

    #[test]
    fn deepseek_flash_is_in_the_catalog() {
        let registry = Registry::from_builtin();
        let (model, _) = registry
            .resolve("deepseek/deepseek-flash", None)
            .expect("DeepSeek Flash model");
        assert!(model.supports_images());
        assert_eq!(
            model.map_thinking_level(ThinkingLevel::Medium),
            ThinkingLevel::High
        );
        assert_eq!(
            model.map_thinking_level(ThinkingLevel::High),
            ThinkingLevel::High
        );
    }

    #[test]
    fn resolve_patterns() {
        let r = Registry::from_builtin();
        let (m, t) = r.resolve("sonnet", None).expect("sonnet resolves");
        assert!(m.id.contains("sonnet"));
        assert!(t.is_none());

        let (m, t) = r.resolve("sonnet:high", None).expect("thinking suffix");
        assert!(m.id.contains("sonnet"));
        assert_eq!(t, Some(ThinkingLevel::High));

        let (m, _) = r.resolve("openai/gpt", None).expect("provider prefix");
        assert_eq!(m.provider, "openai");
    }

    /// The comparison as it was when it lowered both sides on every call.
    fn reference_pattern_matches(pattern: &str, value: &str) -> bool {
        // Simple `*` glob, case-insensitive.
        let pattern = pattern.to_lowercase();
        let value = value.to_lowercase();
        let parts: Vec<&str> = pattern.split('*').collect();
        if parts.len() == 1 {
            return value.contains(&pattern);
        }
        let mut pos = 0usize;
        for (i, part) in parts.iter().enumerate() {
            if part.is_empty() {
                continue;
            }
            match value[pos..].find(part) {
                Some(found) => {
                    if i == 0 && found != 0 {
                        return false;
                    }
                    pos += found + part.len();
                }
                None => return false,
            }
        }
        if let Some(last) = parts.last()
            && !last.is_empty()
            && !value.ends_with(last)
        {
            return false;
        }
        true
    }

    #[test]
    fn pattern_matching_agrees_with_the_reference_for_the_whole_catalog() {
        let registry = Registry::from_builtin();
        let patterns = [
            "claude-*",
            "Claude-Opus-*",
            "anthropic/claude-opus-5-5",
            "openai-codex/gpt-6-sol",
            "openrouter/anthropic/*",
            "azure-openai-responses/gpt-6.1-*",
            "*-sol",
            "*",
            "**",
            "gpt*sol*",
            "*/kimi-*",
            "amazon-bedrock/amazon.nova-2-lite-v1:0",
            "  google/gemini-4-argon  ",
            "no-such-model",
            "",
        ];
        for count in [1, 3, patterns.len()] {
            for chosen in patterns.windows(count) {
                let chosen: Vec<String> =
                    chosen.iter().map(|pattern| pattern.to_string()).collect();
                let canonical: Vec<String> = chosen
                    .iter()
                    .map(|pattern| match pattern.trim().split_once('/') {
                        Some((provider, rest)) => {
                            format!("{}/{rest}", canonical_provider_id(provider))
                        }
                        None => pattern.trim().to_owned(),
                    })
                    .collect();
                let expected: Vec<&Model> = registry
                    .all()
                    .iter()
                    .filter(|model| {
                        canonical.iter().any(|pattern| {
                            reference_pattern_matches(pattern, &model.id)
                                || reference_pattern_matches(
                                    pattern,
                                    &format!("{}/{}", model.provider, model.id),
                                )
                        })
                    })
                    .collect();
                let actual = registry.match_patterns(&chosen);
                assert_eq!(actual.iter().collect::<Vec<_>>(), expected, "{chosen:?}");
            }
        }
    }

    #[test]
    #[ignore = "release-mode performance benchmark"]
    fn benchmark_performance_match_patterns() {
        let registry = Registry::from_builtin();
        let patterns: Vec<String> = registry
            .all()
            .iter()
            .step_by(registry.all().len() / 30)
            .take(30)
            .map(|model| format!("{}/{}", model.provider, model.id))
            .collect();
        kiss_bench::measure(
            "registry_match_30_patterns",
            15,
            3,
            "30_patterns_whole_catalog",
            || registry.match_patterns(&patterns).len(),
        );
    }

    #[test]
    fn glob_patterns() {
        let r = Registry::from_builtin();
        let matched = r.match_patterns(&["claude-*".to_string()]);
        assert!(!matched.is_empty());
        assert!(matched.iter().all(|m| m.id.starts_with("claude-")));
    }

    #[test]
    fn account_model_filter_only_changes_selected_provider() {
        let mut registry = Registry::from_builtin();
        let keep = registry
            .all()
            .iter()
            .find(|model| model.provider == "github-copilot")
            .unwrap()
            .id
            .clone();
        registry.retain_provider_models("github-copilot", std::slice::from_ref(&keep));
        assert_eq!(
            registry
                .all()
                .iter()
                .filter(|model| model.provider == "github-copilot")
                .map(|model| model.id.as_str())
                .collect::<Vec<_>>(),
            [keep.as_str()]
        );
        assert!(
            registry
                .all()
                .iter()
                .any(|model| model.provider == "openai")
        );
    }

    #[test]
    fn overlay_merges() {
        let mut r = Registry::from_builtin();
        r.merge_catalog(
            r#"{"providers": {"ollama": {"baseUrl": "http://localhost:11434/v1", "api": "openai-completions", "apiKey": "ollama", "models": [{"id": "llama3.1:8b"}]}}}"#,
        )
        .unwrap();
        let (m, _) = r.resolve("ollama/llama3.1:8b", None).expect("custom model");
        assert_eq!(m.api, "openai-completions");
        assert_eq!(
            r.declared_keys.get("ollama").map(String::as_str),
            Some("ollama")
        );
    }

    #[test]
    fn custom_model_can_override_api_and_headers() {
        let mut registry = Registry::from_builtin();
        registry
            .merge_catalog(
                r#"{"providers":{"custom":{"baseUrl":"http://localhost","api":"openai-completions","headers":{"x-provider":"one"},"models":[{"id":"mixed","api":"openai-responses","headers":{"x-model":"two"}}]}}}"#,
            )
            .unwrap();
        let (model, _) = registry.resolve("custom/mixed", None).unwrap();
        assert_eq!(model.api, "openai-responses");
        assert_eq!(model.headers["x-provider"], "one");
        assert_eq!(model.headers["x-model"], "two");
    }

    #[test]
    fn available_models_require_authentication_or_manual_configuration() {
        let mut registry = Registry::from_builtin();
        registry
            .merge_catalog(
                r#"{"providers":{"local":{"baseUrl":"http://localhost","api":"openai-completions","models":[{"id":"local-model"}]}}}"#,
            )
            .unwrap();
        let available = registry.available_models_for(&BTreeSet::from(["openai".into()]));
        assert!(
            available
                .iter()
                .any(|(_, model)| model.provider == "openai")
        );
        assert!(available.iter().any(|(_, model)| model.provider == "local"));
        assert!(
            !available
                .iter()
                .any(|(_, model)| model.provider == "anthropic")
        );
    }

    #[test]
    fn finish_reason_compat_deep_merges_at_provider_and_model_levels() {
        let mut registry = Registry::from_builtin();
        registry
            .merge_catalog(
                r#"{"providers":{"custom":{"baseUrl":"http://localhost","api":"openai-completions","compat":{"supportsFinishReason":true,"supportsUsageInStreaming":false},"models":[{"id":"strict"},{"id":"lenient","compat":{"supportsFinishReason":false}}]}}}"#,
            )
            .unwrap();
        let (strict, _) = registry.resolve("custom/strict", None).unwrap();
        let strict = strict.compat.unwrap();
        assert_eq!(strict.supports_finish_reason, Some(true));
        assert_eq!(strict.supports_usage_in_streaming, Some(false));

        let (lenient, _) = registry.resolve("custom/lenient", None).unwrap();
        let lenient = lenient.compat.unwrap();
        assert_eq!(lenient.supports_finish_reason, Some(false));
        assert_eq!(lenient.supports_usage_in_streaming, Some(false));
    }

    #[test]
    fn radius_dynamic_config_creates_pi_messages_models() {
        let mut registry = Registry::from_builtin();
        let config: RadiusGatewayConfig = serde_json::from_str(
            r#"{"baseUrl":"https://gateway.example/v1","models":[{"id":"gateway-model","name":"Gateway model","reasoning":true,"input":["text","image"],"cost":{"input":1.0,"output":2.0,"cacheRead":0.1,"cacheWrite":0.2},"contextWindow":200000,"maxTokens":32000}]}"#,
        )
        .unwrap();
        registry.merge_radius_config(config);
        let (model, _) = registry.resolve("radius/gateway-model", None).unwrap();
        assert_eq!(model.api, "pi-messages");
        assert_eq!(model.base_url, "https://gateway.example/v1");
        assert!(model.supports_images());
    }

    #[test]
    fn cursor_fallback_is_a_native_model() {
        let registry = Registry::from_builtin();
        let (model, _) = registry.resolve("cursor/auto", None).unwrap();
        assert_eq!(model.provider, "cursor");
        assert_eq!(model.api, "cursor-agent");
        assert!(model.supports_images());
        assert!(BUILTIN_PROVIDER_IDS.contains(&"cursor"));
    }

    #[test]
    fn databricks_gateway_uses_responses_and_anthropic_routes() {
        let registry = Registry::from_builtin();
        let (open, _) = registry
            .resolve("databricks-unity-gateway/system.ai.glm-5-2", None)
            .unwrap();
        assert_eq!(open.api, "openai-responses");
        assert!(open.base_url.ends_with("/ai-gateway/codex/v1"));

        let (claude, _) = registry
            .resolve("databricks-unity-gateway/system.ai.claude-sonnet-4-6", None)
            .unwrap();
        assert_eq!(claude.api, "anthropic-messages");
        assert!(claude.base_url.ends_with("/ai-gateway/anthropic"));
        assert_eq!(claude.headers["x-databricks-use-coding-agent-mode"], "true");
    }

    #[tokio::test]
    async fn databricks_discovery_loads_every_page_and_api_family() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            for (page, body) in [
                (
                    None,
                    r#"{"model_services":[{"name":"model-services/system.ai.claude-opus-5"},{"name":"model-services/system.ai.gpt-6-astra"}],"next_page_token":"next"}"#,
                ),
                (
                    Some("next"),
                    r#"{"model_services":[{"name":"model-services/system.ai.gemini-3-pro"},{"name":"model-services/main.private.model"}]}"#,
                ),
            ] {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                let mut chunk = [0_u8; 4096];
                loop {
                    let count = socket.read(&mut chunk).await.unwrap();
                    request.extend_from_slice(&chunk[..count]);
                    if request.windows(4).any(|part| part == b"\r\n\r\n") {
                        break;
                    }
                }
                let request = String::from_utf8(request).unwrap();
                assert!(request.contains("authorization: Bearer test-token"));
                assert!(request.contains("parent=schemas%2Fsystem.ai"));
                assert_eq!(request.contains("page_token=next"), page.is_some());
                socket
                    .write_all(
                        format!(
                            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                            body.len()
                        )
                        .as_bytes(),
                    )
                    .await
                    .unwrap();
            }
        });

        let mut registry = Registry::from_builtin();
        registry
            .refresh_databricks_unity_gateway_from(&format!("http://{address}"), "test-token")
            .await
            .unwrap();
        server.await.unwrap();

        let models = registry
            .all()
            .iter()
            .filter(|model| model.provider == "databricks-unity-gateway")
            .collect::<Vec<_>>();
        assert_eq!(models.len(), 3);
        assert_eq!(
            registry
                .resolve("databricks-unity-gateway/system.ai.claude-opus-5", None)
                .unwrap()
                .0
                .api,
            "anthropic-messages"
        );
        assert_eq!(
            registry
                .resolve("databricks-unity-gateway/system.ai.gemini-3-pro", None)
                .unwrap()
                .0
                .api,
            "google-generative-ai"
        );
        assert_eq!(
            registry
                .resolve("databricks-unity-gateway/system.ai.gpt-6-astra", None)
                .unwrap()
                .0
                .api,
            "openai-responses"
        );
    }

    #[test]
    fn snowflake_cortex_uses_chat_and_anthropic_routes() {
        let registry = Registry::from_builtin();
        assert_eq!(
            registry
                .all()
                .iter()
                .filter(|model| model.provider == "snowflake-cortex")
                .count(),
            34
        );
        let (open, _) = registry
            .resolve("snowflake-cortex/openai-gpt-5", None)
            .unwrap();
        assert_eq!(open.api, "openai-completions");
        assert!(open.base_url.ends_with("/v1"));

        let (claude, _) = registry
            .resolve("snowflake-cortex/claude-sonnet-4-5", None)
            .unwrap();
        assert_eq!(claude.api, "anthropic-messages");
        assert!(!claude.base_url.ends_with("/v1"));
        assert_eq!(claude.headers["snow-agent-name"], "kiss");
        for id in [
            "claude-opus-5",
            "claude-fable-5-1",
            "openai-gpt-6-astra",
            "deepseek-v4-flash",
            "snowflake-llama-3.3-70b",
        ] {
            assert!(
                registry
                    .resolve(&format!("snowflake-cortex/{id}"), None)
                    .is_some(),
                "missing Snowflake model {id}"
            );
        }
    }
}
