//! Lazy MCP server lifecycle and metadata cache.

use crate::config::{AuthMode, LoadedConfig, ServerEntry};
use crate::oauth;
use anyhow::{Context as _, Result, anyhow, bail};
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, ClientConfig, GetPromptRequestParams, JsonObject,
    ProtocolVersion, ReadResourceRequestParams,
};
use rmcp::service::{ClientInitializeError, RunningService};
use rmcp::transport::auth::AuthClient;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::transport::{StreamableHttpClientTransport, TokioChildProcess};
use rmcp::{ClientLifecycleMode, ClientServiceExt as _, RoleClient};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::process::Command;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

const CACHE_VERSION: u32 = 1;
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);
/// The `protocol` value for the MCP revision without the `initialize` handshake.
const STATELESS_PROTOCOL: &str = "2026-07-28";
/// Bounds `server/discover` after a rejected `initialize`, so that a legacy
/// server that ignores the request does not hold up the error.
const DISCOVER_AFTER_REJECTION: Duration = Duration::from_secs(10);

type Client = RunningService<RoleClient, ClientConfig>;

/// The tools a list or search found. A server that could not answer is
/// named in `unavailable` with the reason, so one broken server does not
/// hide the tools of the others.
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct ToolListing {
    pub tools: Vec<CachedTool>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub unavailable: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CachedTool {
    pub server: String,
    pub name: String,
    pub title: Option<String>,
    pub description: Option<String>,
    pub input_schema: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CachedResource {
    pub server: String,
    pub uri: String,
    pub name: String,
    pub description: Option<String>,
    pub mime_type: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CachedPrompt {
    pub server: String,
    pub name: String,
    pub title: Option<String>,
    pub description: Option<String>,
    pub arguments: Value,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ServerState {
    Disabled,
    NotConnected,
    Cached,
    Connected,
    Failed,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerStatus {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub state: ServerState,
    pub tools: usize,
    pub resources: usize,
    pub prompts: usize,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct CacheFile {
    version: u32,
    servers: BTreeMap<String, ServerCache>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct ServerCache {
    fingerprint: String,
    tools: Vec<CachedTool>,
    resources: Vec<CachedResource>,
    prompts: Vec<CachedPrompt>,
}

enum Runtime {
    Disconnected,
    Connected {
        client: Client,
        usage: Arc<ConnectionUse>,
    },
    Failed(String),
}

/// How one connection is used, shared with the calls in flight on it, so a
/// call that ends or is dropped updates it without the server's lock.
struct ConnectionUse {
    active: std::sync::atomic::AtomicUsize,
    last_used: std::sync::Mutex<Instant>,
}

impl ConnectionUse {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            active: Default::default(),
            last_used: std::sync::Mutex::new(Instant::now()),
        })
    }

    fn touch(&self) {
        *self.last_used.lock().unwrap() = Instant::now();
    }
}

/// One call in flight. Dropping it, when the call ends or its future is
/// dropped, counts the call out and restarts the idle timer.
struct InFlight {
    usage: Arc<ConnectionUse>,
    manager: McpManager,
    server_name: String,
}

impl InFlight {
    fn start(usage: Arc<ConnectionUse>, manager: &McpManager, server_name: &str) -> Self {
        usage
            .active
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        usage.touch();
        Self {
            usage,
            manager: manager.clone(),
            server_name: server_name.to_string(),
        }
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        self.usage
            .active
            .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        self.usage.touch();
        self.manager.schedule_idle_disconnect(&self.server_name);
    }
}

impl Runtime {
    /// The one way to end a connection. Returns false when none was open.
    async fn disconnect_client(&mut self) -> bool {
        if !matches!(self, Self::Connected { .. }) {
            return false;
        }
        let Self::Connected { client, .. } = std::mem::replace(self, Self::Disconnected) else {
            unreachable!("the connection was checked while exclusively borrowed");
        };
        let _ = client.cancel().await;
        true
    }

    fn new() -> Self {
        Self::Disconnected
    }

    fn client(&self) -> Result<&Client> {
        match self {
            Self::Connected { client, .. } => Ok(client),
            _ => bail!("MCP client is not connected"),
        }
    }

    /// How long the connection has had no call in flight.
    fn idle_for(&self) -> Option<Duration> {
        match self {
            Self::Connected { usage, .. }
                if usage.active.load(std::sync::atomic::Ordering::SeqCst) == 0 =>
            {
                Some(usage.last_used.lock().unwrap().elapsed())
            }
            _ => None,
        }
    }
}

struct Inner {
    config: LoadedConfig,
    runtimes: BTreeMap<String, Arc<Mutex<Runtime>>>,
    cache: Mutex<CacheFile>,
    cache_path: PathBuf,
    credential_path: Option<PathBuf>,
}

#[derive(Clone)]
pub struct McpManager {
    inner: Arc<Inner>,
}

impl McpManager {
    pub fn new(config: LoadedConfig) -> Result<Self> {
        let cache_path = kiss_ai::paths::agent_dir()
            .context("no home directory")?
            .join("mcp-cache.json");
        Ok(Self::with_paths(config, cache_path, None))
    }

    pub fn with_paths(
        config: LoadedConfig,
        cache_path: PathBuf,
        credential_path: Option<PathBuf>,
    ) -> Self {
        let runtimes = config
            .config
            .mcp_servers
            .keys()
            .map(|name| (name.clone(), Arc::new(Mutex::new(Runtime::new()))))
            .collect();
        let mut cache = load_cache(&cache_path).unwrap_or_default();
        cache.servers.retain(|name, entry| {
            config
                .config
                .mcp_servers
                .get(name)
                .is_some_and(|server| entry.fingerprint == fingerprint(server))
        });
        Self {
            inner: Arc::new(Inner {
                config,
                runtimes,
                cache: Mutex::new(cache),
                cache_path,
                credential_path,
            }),
        }
    }

    pub fn config(&self) -> &LoadedConfig {
        &self.inner.config
    }

    pub async fn status(&self) -> Vec<ServerStatus> {
        let cache = self.inner.cache.lock().await.clone();
        let mut statuses = Vec::new();
        for (name, server) in &self.inner.config.config.mcp_servers {
            let runtime = self.inner.runtimes[name].lock().await;
            let cached = cache.servers.get(name);
            let state = if server.disabled {
                ServerState::Disabled
            } else if runtime
                .client()
                .is_ok_and(|client| !client.peer().is_transport_closed())
            {
                ServerState::Connected
            } else if matches!(*runtime, Runtime::Failed(_)) {
                ServerState::Failed
            } else if cached.is_some() {
                ServerState::Cached
            } else {
                ServerState::NotConnected
            };
            statuses.push(ServerStatus {
                name: name.clone(),
                description: server.description.clone(),
                state,
                tools: cached.map_or(0, |item| item.tools.len()),
                resources: cached.map_or(0, |item| item.resources.len()),
                prompts: cached.map_or(0, |item| item.prompts.len()),
                error: match &*runtime {
                    Runtime::Failed(error) => Some(error.clone()),
                    _ => None,
                },
            });
        }
        statuses
    }

    pub async fn cached_tools(&self) -> Vec<CachedTool> {
        self.inner
            .cache
            .lock()
            .await
            .servers
            .values()
            .flat_map(|server| server.tools.clone())
            .collect()
    }

    /// The tools of one server, or of every enabled server. A named server
    /// that fails is an error; when listing every server, a failing one is
    /// reported in [`ToolListing::unavailable`] instead.
    pub async fn list_tools(
        &self,
        server_name: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<ToolListing> {
        self.collect_tools(server_name, self.server_names(server_name)?, cancel)
            .await
    }

    async fn collect_tools(
        &self,
        server_name: Option<&str>,
        names: Vec<String>,
        cancel: &CancellationToken,
    ) -> Result<ToolListing> {
        let mut listing = ToolListing::default();
        for name in names {
            match self.refresh_tools(&name, cancel).await {
                Ok(tools) => listing.tools.extend(tools),
                Err(error) if server_name.is_none() && !cancel.is_cancelled() => {
                    listing.unavailable.insert(name, format!("{error:#}"));
                }
                Err(error) => return Err(error),
            }
        }
        Ok(listing)
    }

    pub async fn search_tools(
        &self,
        query: &str,
        server_name: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<ToolListing> {
        let mut cached = Vec::new();
        let mut missing = Vec::new();
        {
            let cache = self.inner.cache.lock().await;
            for name in self.server_names(server_name)? {
                if let Some(server) = cache.servers.get(&name) {
                    cached.extend(server.tools.clone());
                } else {
                    missing.push(name);
                }
            }
        }
        let mut listing = self.collect_tools(server_name, missing, cancel).await?;
        cached.append(&mut listing.tools);
        listing.tools = rank_search_results(cached, query, &self.inner.config.config.mcp_servers);
        Ok(listing)
    }

    pub async fn describe_tool(
        &self,
        server_name: &str,
        tool_name: &str,
        cancel: &CancellationToken,
    ) -> Result<CachedTool> {
        if let Some(found) = self
            .inner
            .cache
            .lock()
            .await
            .servers
            .get(server_name)
            .and_then(|server| server.tools.iter().find(|tool| tool.name == tool_name))
            .cloned()
        {
            return Ok(found);
        }
        self.refresh_tools(server_name, cancel)
            .await?
            .into_iter()
            .find(|tool| tool.name == tool_name)
            .with_context(|| format!("MCP tool `{server_name}/{tool_name}` was not found"))
    }

    pub async fn call_tool(
        &self,
        server_name: &str,
        tool_name: &str,
        arguments: Value,
        cancel: &CancellationToken,
    ) -> Result<rmcp::model::CallToolResult> {
        let arguments = match arguments {
            Value::Object(arguments) => arguments,
            Value::Null => JsonObject::new(),
            _ => bail!("MCP tool arguments must be a JSON object"),
        };
        if let Some(server) = self.inner.config.config.mcp_servers.get(server_name)
            && !tool_is_enabled(server, tool_name)
        {
            bail!(
                "MCP tool `{server_name}/{tool_name}` is turned off by this server's includeTools or excludeTools setting. Call a tool that `list` shows, or change that setting in the MCP configuration."
            )
        }
        let params = CallToolRequestParams::new(tool_name.to_string()).with_arguments(arguments);
        match self
            .request(server_name, "MCP tool call", cancel, |peer| async move {
                peer.call_tool_once(params).await
            })
            .await?
        {
            CallToolResponse::Complete(result) => Ok(result),
            CallToolResponse::InputRequired(_) => bail!(
                "MCP tool `{server_name}/{tool_name}` asked KISS for more input (MCP 2026-07-28 elicitation, sampling, or roots), which KISS does not support. Call the tool with arguments that need no input, or use a client that supports input requests"
            ),
            _ => bail!(
                "MCP tool `{server_name}/{tool_name}` answered with a result type that KISS does not support, such as a task. KISS supports only complete tool results. Call a tool that returns its result at once"
            ),
        }
    }

    pub async fn list_resources(
        &self,
        server_name: &str,
        cancel: &CancellationToken,
    ) -> Result<Vec<CachedResource>> {
        let listed = self
            .request(
                server_name,
                "MCP resource list",
                cancel,
                |peer| async move { peer.list_all_resources().await },
            )
            .await?;
        let resources = listed
            .into_iter()
            .map(|resource| CachedResource {
                server: server_name.to_string(),
                uri: resource.uri,
                name: resource.name,
                description: resource.description,
                mime_type: resource.mime_type,
            })
            .collect::<Vec<_>>();
        self.update_cache(server_name, |cache| cache.resources = resources.clone())
            .await;
        Ok(resources)
    }

    pub async fn read_resource(
        &self,
        server_name: &str,
        uri: &str,
        cancel: &CancellationToken,
    ) -> Result<Value> {
        let params = ReadResourceRequestParams::new(uri);
        let result = self
            .request(
                server_name,
                "MCP resource read",
                cancel,
                |peer| async move { peer.read_resource(params).await },
            )
            .await?;
        Ok(serde_json::to_value(result)?)
    }

    pub async fn list_prompts(
        &self,
        server_name: &str,
        cancel: &CancellationToken,
    ) -> Result<Vec<CachedPrompt>> {
        let listed = self
            .request(server_name, "MCP prompt list", cancel, |peer| async move {
                peer.list_all_prompts().await
            })
            .await?;
        let prompts = listed
            .into_iter()
            .map(|prompt| CachedPrompt {
                server: server_name.to_string(),
                name: prompt.name,
                title: prompt.title,
                description: prompt.description,
                arguments: serde_json::to_value(prompt.arguments).unwrap_or(Value::Null),
            })
            .collect::<Vec<_>>();
        self.update_cache(server_name, |cache| cache.prompts = prompts.clone())
            .await;
        Ok(prompts)
    }

    pub async fn get_prompt(
        &self,
        server_name: &str,
        prompt_name: &str,
        arguments: Value,
        cancel: &CancellationToken,
    ) -> Result<Value> {
        let arguments = match arguments {
            Value::Object(arguments) => arguments,
            Value::Null => JsonObject::new(),
            _ => bail!("MCP prompt arguments must be a JSON object"),
        };
        let params = GetPromptRequestParams::new(prompt_name).with_arguments(arguments);
        let result = self
            .request(
                server_name,
                "MCP prompt request",
                cancel,
                |peer| async move { peer.get_prompt(params).await },
            )
            .await?;
        Ok(serde_json::to_value(result)?)
    }

    pub async fn disconnect(&self, server_name: &str) -> Result<bool> {
        let runtime = self.runtime(server_name)?;
        let mut runtime = runtime.lock().await;
        Ok(runtime.disconnect_client().await)
    }

    pub async fn disconnect_all(&self) {
        for name in self.inner.runtimes.keys() {
            let _ = self.disconnect(name).await;
        }
    }

    async fn refresh_tools(
        &self,
        server_name: &str,
        cancel: &CancellationToken,
    ) -> Result<Vec<CachedTool>> {
        let listed = self
            .request(server_name, "MCP tool list", cancel, |peer| async move {
                peer.list_all_tools().await
            })
            .await?;
        let server = &self.inner.config.config.mcp_servers[server_name];
        let tools = listed
            .into_iter()
            .filter(|tool| tool_is_enabled(server, tool.name.as_ref()))
            .map(|tool| CachedTool {
                server: server_name.to_string(),
                name: tool.name.into_owned(),
                title: tool.title,
                description: tool.description.map(|value| value.into_owned()),
                input_schema: Value::Object((*tool.input_schema).clone()),
            })
            .collect::<Vec<_>>();
        self.update_cache(server_name, |cache| cache.tools = tools.clone())
            .await;
        Ok(tools)
    }

    /// Send one request to a server: connect if needed, wait under the
    /// server's timeout and `cancel`, then restart its idle timer.
    async fn request<T, E, F>(
        &self,
        server_name: &str,
        label: &str,
        cancel: &CancellationToken,
        call: impl FnOnce(rmcp::Peer<RoleClient>) -> F,
    ) -> Result<T>
    where
        F: std::future::Future<Output = std::result::Result<T, E>>,
        E: std::error::Error + Send + Sync + 'static,
    {
        let server = &self.inner.config.config.mcp_servers[server_name];
        let hide_secrets = |error: anyhow::Error| anyhow!(redact(server, &format!("{error:#}")));
        let runtime = self.runtime(server_name)?;
        // Hold the server's lock only to connect and to count the call, so
        // calls to one server run in parallel and status never waits on one.
        let (peer, _in_flight) = {
            let mut guard = runtime.lock().await;
            self.ensure_connected(server_name, &mut guard)
                .await
                .map_err(hide_secrets)?;
            let Runtime::Connected { client, usage } = &*guard else {
                bail!("MCP client is not connected");
            };
            (
                client.peer().clone(),
                InFlight::start(usage.clone(), self, server_name),
            )
        };
        wait_request(call(peer), self.timeout(server_name), cancel, label)
            .await
            .map_err(hide_secrets)
    }

    /// How long a server may sit unused before it is disconnected: its
    /// `idleTimeout` in minutes (10 by default), or never when its
    /// lifecycle is "persistent".
    fn idle_limit(&self, server_name: &str) -> Option<Duration> {
        let server = &self.inner.config.config.mcp_servers[server_name];
        (server.lifecycle.as_deref() != Some("persistent"))
            .then(|| Duration::from_secs(server.idle_timeout.unwrap_or(10).saturating_mul(60)))
    }

    async fn update_cache(&self, server_name: &str, update: impl FnOnce(&mut ServerCache)) {
        let mut cache = self.inner.cache.lock().await;
        let server = &self.inner.config.config.mcp_servers[server_name];
        let entry = cache
            .servers
            .entry(server_name.to_string())
            .or_insert_with(|| ServerCache {
                fingerprint: fingerprint(server),
                ..Default::default()
            });
        update(entry);
        cache.version = CACHE_VERSION;
        let _ = save_cache(&self.inner.cache_path, &cache);
    }

    async fn ensure_connected(&self, server_name: &str, runtime: &mut Runtime) -> Result<()> {
        let server = self
            .inner
            .config
            .config
            .mcp_servers
            .get(server_name)
            .with_context(|| format!("MCP server `{server_name}` is not configured"))?;
        if server.disabled {
            bail!("MCP server `{server_name}` is disabled")
        }
        if let Some(limit) = self.idle_limit(server_name)
            && runtime.idle_for().is_some_and(|idle| idle >= limit)
        {
            runtime.disconnect_client().await;
        }
        // A server whose process exited or whose stream closed is no longer
        // connected, whatever the runtime last recorded: start it again.
        if runtime
            .client()
            .is_ok_and(|client| client.peer().is_transport_closed())
        {
            runtime.disconnect_client().await;
        }
        if matches!(runtime, Runtime::Connected { .. }) {
            return Ok(());
        }
        let result = connect(server_name, server, self.inner.credential_path.clone()).await;
        match result {
            Ok(client) => {
                *runtime = Runtime::Connected {
                    client,
                    usage: ConnectionUse::new(),
                };
                self.schedule_idle_disconnect(server_name);
                Ok(())
            }
            Err(error) => {
                *runtime = Runtime::Failed(redact(server, &error.to_string()));
                Err(error)
            }
        }
    }

    fn runtime(&self, server_name: &str) -> Result<Arc<Mutex<Runtime>>> {
        self.inner
            .runtimes
            .get(server_name)
            .cloned()
            .with_context(|| format!("MCP server `{server_name}` is not configured"))
    }

    fn server_names(&self, one: Option<&str>) -> Result<Vec<String>> {
        if let Some(name) = one {
            let server = self
                .inner
                .config
                .config
                .mcp_servers
                .get(name)
                .with_context(|| format!("MCP server `{name}` is not configured"))?;
            if server.disabled {
                bail!("MCP server `{name}` is disabled")
            }
            return Ok(vec![name.to_string()]);
        }
        Ok(self
            .inner
            .config
            .config
            .mcp_servers
            .iter()
            .filter(|(_, server)| !server.disabled)
            .map(|(name, _)| name.clone())
            .collect())
    }

    fn timeout(&self, server_name: &str) -> Duration {
        self.inner.config.config.mcp_servers[server_name]
            .request_timeout_ms
            .map(Duration::from_millis)
            .filter(|duration| !duration.is_zero())
            .unwrap_or(DEFAULT_TIMEOUT)
    }

    fn schedule_idle_disconnect(&self, server_name: &str) {
        let Some(delay) = self.idle_limit(server_name) else {
            return;
        };
        let manager = self.clone();
        let name = server_name.to_string();
        tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            let Ok(runtime) = manager.runtime(&name) else {
                return;
            };
            let mut runtime = runtime.lock().await;
            if runtime.idle_for().is_some_and(|idle| idle >= delay) {
                runtime.disconnect_client().await;
            }
        });
    }
}

/// `initialize` first, as servers of earlier MCP revisions expect: some stop
/// answering after a request that they do not know. Only a server that
/// answers `initialize` with an error is asked again, on a new connection,
/// with `server/discover` of MCP 2026-07-28. `"protocol": "2026-07-28"`
/// skips `initialize`.
async fn connect(
    server_name: &str,
    server: &ServerEntry,
    credential_path: Option<PathBuf>,
) -> Result<Client> {
    if server.protocol.as_deref() == Some(STATELESS_PROTOCOL) {
        return open(server_name, server, credential_path, stateless_lifecycle())
            .await?
            .with_context(|| {
                format!(
                    "MCP server `{server_name}` did not accept `server/discover` of MCP 2026-07-28, which its `\"protocol\": \"2026-07-28\"` setting requires. Remove `protocol`, or set it to \"auto\" to start with `initialize`"
                )
            });
    }
    let rejection = match open(
        server_name,
        server,
        credential_path.clone(),
        ClientLifecycleMode::Initialize,
    )
    .await?
    {
        Ok(client) => return Ok(client),
        Err(
            error @ (ClientInitializeError::JsonRpcError(_)
            | ClientInitializeError::UncorrelatedErrorResponse { .. }),
        ) => error,
        Err(error) => return Err(error.into()),
    };
    let discovered = tokio::time::timeout(
        DISCOVER_AFTER_REJECTION,
        open(server_name, server, credential_path, stateless_lifecycle()),
    )
    .await;
    let discover_error = match discovered {
        Ok(Ok(Ok(client))) => return Ok(client),
        Ok(Ok(Err(error))) => error.to_string(),
        Ok(Err(error)) => format!("{error:#}"),
        Err(_) => format!("no answer in {} s", DISCOVER_AFTER_REJECTION.as_secs()),
    };
    bail!(
        "MCP server `{server_name}` rejected `initialize` ({rejection}), and `server/discover` of MCP 2026-07-28 failed too ({discover_error}). Check that the server speaks an MCP revision from 2024-11-05 to 2026-07-28, and read its log for the cause"
    )
}

fn stateless_lifecycle() -> ClientLifecycleMode {
    ClientLifecycleMode::Discover {
        preferred_versions: vec![ProtocolVersion::V_2026_07_28],
    }
}

/// Sends SIGTERM to a stdio server's process group once the server exited.
/// rmcp only waits for a server that is gone, and helpers it started (a
/// wrapper's server, a helper with pipes of its own) would keep running.
#[cfg(unix)]
#[derive(Debug)]
struct EndGroupOnExit;

#[cfg(unix)]
impl process_wrap::tokio::CommandWrapper for EndGroupOnExit {
    fn wrap_child(
        &mut self,
        child: Box<dyn process_wrap::tokio::ChildWrapper>,
        _core: &process_wrap::tokio::CommandWrap,
    ) -> std::io::Result<Box<dyn process_wrap::tokio::ChildWrapper>> {
        Ok(Box::new(EndGroupOnExitChild(child)))
    }
}

#[cfg(unix)]
#[derive(Debug)]
struct EndGroupOnExitChild(Box<dyn process_wrap::tokio::ChildWrapper>);

#[cfg(unix)]
impl process_wrap::tokio::ChildWrapper for EndGroupOnExitChild {
    fn inner(&self) -> &dyn process_wrap::tokio::ChildWrapper {
        self.0.as_ref()
    }

    fn inner_mut(&mut self) -> &mut dyn process_wrap::tokio::ChildWrapper {
        self.0.as_mut()
    }

    fn into_inner(self: Box<Self>) -> Box<dyn process_wrap::tokio::ChildWrapper> {
        self.0
    }

    fn wait(
        &mut self,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = std::io::Result<std::process::ExitStatus>> + Send + '_,
        >,
    > {
        Box::pin(async {
            let status = self.0.wait().await?;
            // ESRCH when no helper is left.
            let _ = self.0.signal(libc::SIGTERM);
            Ok(status)
        })
    }
}

/// Start the server's transport and run `lifecycle` on it. The outer error is
/// a transport that did not start; the inner one is a failed handshake.
async fn open(
    server_name: &str,
    server: &ServerEntry,
    credential_path: Option<PathBuf>,
    lifecycle: ClientLifecycleMode,
) -> Result<Result<Client, ClientInitializeError>> {
    // rmcp otherwise sends 2026-07-28 in `initialize`, which servers of both
    // revisions answer with the stateless one.
    let config =
        ClientConfig::default().with_protocol_version(ProtocolVersion::LATEST_WITH_INITIALIZE);
    if let Some(command) = &server.command {
        let command = expand_env(command);
        let cwd = server
            .cwd
            .as_deref()
            .map(|value| kiss_ai::paths::expand_home(&expand_env(value)));
        #[cfg(windows)]
        let command = {
            let path = server
                .env
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case("PATH"))
                .map(|(_, value)| std::ffi::OsString::from(expand_env(value)))
                .or_else(|| std::env::var_os("PATH"));
            // Rust only supplies .exe automatically. Resolve .cmd launchers as well.
            let search_cwd = std::path::absolute(cwd.as_deref().unwrap_or(Path::new(".")))?;
            which::which_in(&command, path, search_cwd).unwrap_or_else(|_| PathBuf::from(command))
        };
        let mut process = Command::new(command);
        process.args(server.args.iter().map(|value| expand_env(value)));
        process.envs(
            server
                .env
                .iter()
                .map(|(key, value)| (key, expand_env(value))),
        );
        if let Some(cwd) = cwd {
            process.current_dir(cwd);
        }
        // Its own process group (a job object on Windows), so the end of the
        // server also ends its helpers and wrapped servers, even when it
        // exited on its own.
        let mut process = process_wrap::tokio::CommandWrap::from(process);
        #[cfg(unix)]
        process
            .wrap(process_wrap::tokio::ProcessGroup::leader())
            .wrap(EndGroupOnExit);
        #[cfg(windows)]
        process
            .wrap(process_wrap::tokio::KillOnDrop)
            .wrap(process_wrap::tokio::JobObject);
        let transport = TokioChildProcess::new(process)
            .with_context(|| format!("start MCP server `{server_name}`"))?;
        return Ok(config.serve_with_lifecycle(transport, lifecycle).await);
    }

    crate::ensure_tls_crypto_provider();
    let url = expand_env(server.url.as_deref().context("MCP URL is missing")?);
    let transport_config = http_transport_config(server, &url)?;
    if server.auth_mode() == Some(AuthMode::OAuth) {
        let oauth_config = server.oauth.clone().unwrap_or_default();
        let mut manager =
            oauth::new_manager(server_name, &url, &oauth_config, credential_path).await?;
        if !manager.initialize_from_store().await? {
            bail!(
                "MCP server `{server_name}` needs OAuth login. Run `kiss mcp login {server_name}`"
            )
        }
        let client = AuthClient::new(kiss_ai::stream::http_client().clone(), manager);
        let transport = StreamableHttpClientTransport::with_client(client, transport_config);
        return Ok(config.serve_with_lifecycle(transport, lifecycle).await);
    }

    if let Some(provider) = server.auth_provider() {
        let client = crate::provider_auth::ProviderTokenClient::new(provider);
        let transport = StreamableHttpClientTransport::with_client(client, transport_config);
        return Ok(config.serve_with_lifecycle(transport, lifecycle).await);
    }

    let transport = StreamableHttpClientTransport::with_client(
        kiss_ai::stream::http_client().clone(),
        transport_config,
    );
    Ok(config.serve_with_lifecycle(transport, lifecycle).await)
}

pub async fn probe_oauth_challenge(server: &ServerEntry) -> Result<Option<String>> {
    crate::ensure_tls_crypto_provider();
    let url = expand_env(server.url.as_deref().context("MCP URL is missing")?);
    let transport = StreamableHttpClientTransport::with_client(
        kiss_ai::stream::http_client().clone(),
        http_transport_config(server, &url)?,
    );
    let lifecycle = if server.protocol.as_deref() == Some(STATELESS_PROTOCOL) {
        stateless_lifecycle()
    } else {
        ClientLifecycleMode::Initialize
    };
    let config =
        ClientConfig::default().with_protocol_version(ProtocolVersion::LATEST_WITH_INITIALIZE);
    match config.serve_with_lifecycle(transport, lifecycle).await {
        Ok(client) => {
            let _ = client.cancel().await;
            Ok(None)
        }
        // The server answered without asking for a sign-in.
        Err(
            ClientInitializeError::JsonRpcError(_)
            | ClientInitializeError::UncorrelatedErrorResponse { .. },
        ) => Ok(None),
        Err(error) => match error.auth_challenge() {
            Some(challenge) => Ok(Some(challenge.to_string())),
            None => Err(error.into()),
        },
    }
}

fn http_transport_config(
    server: &ServerEntry,
    url: &str,
) -> Result<StreamableHttpClientTransportConfig> {
    let mut headers = HashMap::new();
    for (name, value) in &server.headers {
        headers.insert(
            http::HeaderName::try_from(name)?,
            http::HeaderValue::try_from(expand_env(value))?,
        );
    }
    let mut config = StreamableHttpClientTransportConfig::with_uri(url)
        .custom_headers(headers)
        .reinit_on_expired_session(true);
    if server.auth_mode() == Some(AuthMode::Bearer) {
        let token = server
            .bearer_token
            .as_ref()
            .map(|value| expand_env(value))
            .or_else(|| {
                server
                    .bearer_token_env
                    .as_ref()
                    .and_then(|name| std::env::var(name).ok())
            })
            .context("MCP bearer token is not configured")?;
        config = config.auth_header(token);
    }
    Ok(config)
}

async fn wait_request<F, T, E>(
    future: F,
    timeout: Duration,
    cancel: &CancellationToken,
    label: &str,
) -> Result<T>
where
    F: std::future::Future<Output = std::result::Result<T, E>>,
    E: std::error::Error + Send + Sync + 'static,
{
    tokio::select! {
        _ = cancel.cancelled() => bail!("{label} cancelled"),
        result = tokio::time::timeout(timeout, future) => {
            result
                .with_context(|| format!("{label} timed out after {} ms", timeout.as_millis()))?
                .map_err(anyhow::Error::new)
        }
    }
}

fn tool_is_enabled(server: &ServerEntry, name: &str) -> bool {
    (server.include_tools.is_empty() || server.include_tools.iter().any(|item| item == name))
        && !server.exclude_tools.iter().any(|item| item == name)
}

/// Hide in `text` the secret values a server's configuration expands
/// (`${NAME}` references, `bearerTokenEnv`, the bearer token), so an error
/// that quotes a URL or a header shows the reference, not the secret.
fn redact(server: &ServerEntry, text: &str) -> String {
    let config = serde_json::to_string(server).unwrap_or_default();
    let mut secrets: Vec<(String, String)> = config
        .split("${")
        .skip(1)
        .filter_map(|rest| rest.split_once('}'))
        .map(|(name, _)| name)
        .chain(server.bearer_token_env.as_deref())
        .map(|name| {
            (
                format!("${{{name}}}"),
                std::env::var(name).unwrap_or_default(),
            )
        })
        .chain(
            server
                .bearer_token
                .iter()
                .map(|token| ("<bearer token>".to_string(), expand_env(token))),
        )
        // Short values such as `1` or `true` are not secrets, and replacing
        // them would garble the message.
        .filter(|(_, value)| value.len() >= 8)
        .collect();
    secrets.sort_by_key(|(_, value)| std::cmp::Reverse(value.len()));
    secrets
        .into_iter()
        .fold(text.to_string(), |text, (name, value)| {
            text.replace(&value, &name)
        })
}

fn expand_env(value: &str) -> String {
    let mut output = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(start) = rest.find("${") {
        output.push_str(&rest[..start]);
        let tail = &rest[start + 2..];
        let Some(end) = tail.find('}') else {
            output.push_str(&rest[start..]);
            return output;
        };
        let name = &tail[..end];
        output.push_str(&std::env::var(name).unwrap_or_default());
        rest = &tail[end + 1..];
    }
    output.push_str(rest);
    output
}

fn fingerprint(server: &ServerEntry) -> String {
    let encoded = serde_json::to_vec(server).unwrap_or_default();
    Sha256::digest(encoded)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn load_cache(path: &Path) -> Result<CacheFile> {
    let text = std::fs::read_to_string(path)?;
    let cache: CacheFile = serde_json::from_str(&text)?;
    if cache.version != CACHE_VERSION {
        return Ok(CacheFile::default());
    }
    Ok(cache)
}

fn save_cache(path: &Path, cache: &CacheFile) -> Result<()> {
    kiss_ai::config_file::with_lock(path, || {
        kiss_ai::config_file::write_private_json(path, cache)
    })
}

/// Keep the tools whose text contains every query word, best matches first.
fn rank_search_results(
    mut tools: Vec<CachedTool>,
    query: &str,
    servers: &BTreeMap<String, ServerEntry>,
) -> Vec<CachedTool> {
    let terms: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    let server_description = |server: &str| {
        servers
            .get(server)
            .and_then(|entry| entry.description.as_deref())
            .unwrap_or("")
            .to_lowercase()
    };
    tools.retain(|tool| {
        let haystack = format!(
            "{} {} {} {} {}",
            tool.server,
            tool.name,
            tool.title.as_deref().unwrap_or(""),
            tool.description.as_deref().unwrap_or(""),
            server_description(&tool.server),
        )
        .to_lowercase();
        terms.iter().all(|term| haystack.contains(term))
    });
    // Exact names first, then tools whose server and tool name are both
    // query words (`peekaboo app`), then tools whose own text matches
    // every term, then tools that match only through their server
    // description.
    tools.sort_by_key(|tool| {
        let name_match = tool.name.to_lowercase() == query.trim().to_lowercase();
        let full_name_match = [&tool.server, &tool.name]
            .iter()
            .all(|name| terms.contains(&name.to_lowercase()));
        let own_text = format!(
            "{} {} {} {}",
            tool.server,
            tool.name,
            tool.title.as_deref().unwrap_or(""),
            tool.description.as_deref().unwrap_or("")
        )
        .to_lowercase();
        let own_match = terms.iter().all(|term| own_text.contains(term));
        (
            !name_match,
            !full_name_match,
            !own_match,
            tool.server.clone(),
            tool.name.clone(),
        )
    });
    tools
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{ConfigPaths, McpConfig};
    use kiss_agent::AgentTool as _;
    use serde_json::json;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    fn loaded(temp: &tempfile::TempDir, server: ServerEntry) -> LoadedConfig {
        let project = temp.path().join("project");
        let paths = ConfigPaths::for_home(&temp.path().join("home"), &project);
        let mut config = McpConfig::default();
        config.mcp_servers.insert("demo".to_string(), server);
        LoadedConfig {
            config,
            sources: BTreeMap::new(),
            paths,
        }
    }

    #[tokio::test]
    async fn an_excluded_tool_cannot_be_called_and_a_broken_server_does_not_fail_the_list() {
        let temp = tempfile::tempdir().unwrap();
        let server = ServerEntry {
            command: Some(temp.path().join("missing-server").display().to_string()),
            exclude_tools: vec!["echo".into()],
            ..Default::default()
        };
        let manager =
            McpManager::with_paths(loaded(&temp, server), temp.path().join("cache.json"), None);
        let cancel = CancellationToken::new();
        let error = manager
            .call_tool("demo", "echo", Value::Null, &cancel)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("excludeTools"), "{error}");

        let listing = manager.list_tools(None, &cancel).await.unwrap();
        assert!(listing.tools.is_empty());
        assert!(listing.unavailable.contains_key("demo"), "{listing:?}");
        assert!(manager.list_tools(Some("demo"), &cancel).await.is_err());
    }

    #[test]
    fn errors_show_the_reference_instead_of_the_expanded_secret() {
        let name = "KISS_MCP_REDACT_TEST_TOKEN";
        // SAFETY: the variable name is unique to this test.
        unsafe { std::env::set_var(name, "s3cr3t-value-123") };
        let server = ServerEntry {
            url: Some(format!("https://example.test/mcp?key=${{{name}}}")),
            ..Default::default()
        };
        assert_eq!(
            redact(
                &server,
                "error sending request for url (https://example.test/mcp?key=s3cr3t-value-123)"
            ),
            format!("error sending request for url (https://example.test/mcp?key=${{{name}}})")
        );
    }

    #[test]
    fn only_a_persistent_server_has_no_idle_limit() {
        let temp = tempfile::tempdir().unwrap();
        let limit = |lifecycle: Option<&str>| {
            let server = ServerEntry {
                command: Some("true".to_string()),
                lifecycle: lifecycle.map(str::to_string),
                idle_timeout: Some(2),
                ..Default::default()
            };
            McpManager::with_paths(loaded(&temp, server), temp.path().join("cache.json"), None)
                .idle_limit("demo")
        };
        assert_eq!(limit(None), Some(Duration::from_secs(120)));
        assert_eq!(limit(Some("persistent")), None);
    }

    #[tokio::test]
    async fn construction_is_lazy() {
        let temp = tempfile::tempdir().unwrap();
        let marker = temp.path().join("started");
        let server = ServerEntry {
            command: Some("sh".to_string()),
            args: vec![
                "-c".to_string(),
                format!("touch {}; exit 1", marker.display()),
            ],
            ..Default::default()
        };
        let manager = McpManager::with_paths(
            loaded(&temp, server),
            temp.path().join("cache.json"),
            Some(temp.path().join("oauth.json")),
        );
        let status = manager.status().await;
        assert_eq!(status.len(), 1);
        assert!(!marker.exists());
    }

    #[test]
    fn search_ranks_full_name_matches_and_folds_unicode_case() {
        let tool = |server: &str, name: &str, description: &str| CachedTool {
            server: server.into(),
            name: name.into(),
            title: None,
            description: Some(description.into()),
            input_schema: json!({}),
        };
        let tools = vec![
            tool("browser", "open", "Open an app window in peekaboo mode"),
            tool(
                "notes",
                "peekaboo_list",
                "List the apps that peekaboo can see",
            ),
            tool("peekaboo", "app", "Control an application"),
            tool("search", "suche", "Durchsucht CAFÉ-Notizen und 搜索记录"),
        ];
        let names = |query: &str| {
            rank_search_results(tools.clone(), query, &BTreeMap::new())
                .into_iter()
                .map(|tool| format!("{}/{}", tool.server, tool.name))
                .collect::<Vec<_>>()
        };
        assert_eq!(names("peekaboo app")[0], "peekaboo/app");
        assert_eq!(names("café"), ["search/suche"]);
        assert_eq!(names("搜索"), ["search/suche"]);
        assert_eq!(names("Suche")[0], "search/suche");
    }

    #[tokio::test]
    async fn server_description_reaches_status_and_the_tool_description() {
        use kiss_agent::tool::AgentTool as _;
        let temp = tempfile::tempdir().unwrap();
        let server = ServerEntry {
            description: Some("Team tickets and incidents\nignored second line".to_string()),
            command: Some("true".to_string()),
            ..Default::default()
        };
        let manager =
            McpManager::with_paths(loaded(&temp, server), temp.path().join("cache.json"), None);
        let status = manager.status().await;
        assert_eq!(
            status[0].description.as_deref(),
            Some("Team tickets and incidents\nignored second line")
        );
        let description = crate::McpTool::new(manager).description();
        assert!(description.ends_with("\nServer `demo`: Team tickets and incidents"));
    }

    #[test]
    fn a_heading_line_is_skipped_in_the_server_summary() {
        use kiss_agent::tool::AgentTool as _;
        let temp = tempfile::tempdir().unwrap();
        let server = ServerEntry {
            description: Some("Azure MCP server usage rules:\nUse it for Azure resources".into()),
            command: Some("true".to_string()),
            ..Default::default()
        };
        let manager =
            McpManager::with_paths(loaded(&temp, server), temp.path().join("cache.json"), None);
        let description = crate::McpTool::new(manager).description();
        assert!(description.ends_with("\nServer `demo`: Use it for Azure resources"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_server_whose_process_exited_is_started_again() {
        // The fixture answers one tool list and then exits.
        let script = r#"
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-11-25","capabilities":{"tools":{}},"serverInfo":{"name":"stdio-test","version":"1.0.0"}}}\n' "$id"
      ;;
    *'"method":"tools/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"echo","inputSchema":{"type":"object"}}]}}\n' "$id"
      exit 0
      ;;
  esac
done
"#;
        let temp = tempfile::tempdir().unwrap();
        let server = ServerEntry {
            command: Some("sh".to_string()),
            args: vec!["-c".to_string(), script.to_string()],
            ..Default::default()
        };
        let manager =
            McpManager::with_paths(loaded(&temp, server), temp.path().join("cache.json"), None);
        let cancel = CancellationToken::new();
        assert_eq!(
            manager
                .list_tools(Some("demo"), &cancel)
                .await
                .unwrap()
                .tools
                .len(),
            1
        );
        let mut closed = false;
        for _ in 0..100 {
            let runtime = manager.inner.runtimes["demo"].lock().await;
            if runtime
                .client()
                .is_ok_and(|client| client.peer().is_transport_closed())
            {
                closed = true;
                break;
            }
            drop(runtime);
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(closed, "the fixture process should have exited");
        assert_eq!(
            manager
                .list_tools(Some("demo"), &cancel)
                .await
                .unwrap()
                .tools
                .len(),
            1
        );
        manager.disconnect_all().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_helper_does_not_outlive_a_stdio_server_that_exited_on_its_own() {
        let temp = tempfile::tempdir().unwrap();
        let pid_file = temp.path().join("helper.pid");
        // The fixture starts a helper with its own stdio, answers one tool
        // list, and then exits.
        let script = r#"
sleep 300 </dev/null >/dev/null 2>&1 &
echo $! > "$1"
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-11-25","capabilities":{"tools":{}},"serverInfo":{"name":"stdio-test","version":"1.0.0"}}}\n' "$id"
      ;;
    *'"method":"tools/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[]}}\n' "$id"
      exit 0
      ;;
  esac
done
"#;
        let server = stdio_server(&temp, script, &[pid_file.to_str().unwrap()]);
        let manager =
            McpManager::with_paths(loaded(&temp, server), temp.path().join("cache.json"), None);
        let cancel = CancellationToken::new();
        manager.list_tools(Some("demo"), &cancel).await.unwrap();
        let pid: i32 = std::fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let alive = || unsafe { libc::kill(pid, 0) } == 0;
        let mut gone = false;
        for _ in 0..250 {
            if !alive() {
                gone = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        if !gone {
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
        assert!(
            gone,
            "the helper of an exited stdio server is still running"
        );
        manager.disconnect_all().await;
    }

    /// A stdio server that runs the `sh` script with `args` as `$1`, `$2`, ...
    /// On Windows, a `.cmd` launcher on `PATH` runs the script with Git Bash.
    fn stdio_server(temp: &tempfile::TempDir, script: &str, args: &[&str]) -> ServerEntry {
        let args = args.iter().map(|arg| arg.to_string());
        if !cfg!(windows) {
            return ServerEntry {
                command: Some("sh".to_string()),
                args: ["-c".to_string(), script.to_string(), "fixture".into()]
                    .into_iter()
                    .chain(args)
                    .collect(),
                ..Default::default()
            };
        }
        let shell = kiss_agent::tools::shell::command(None, "", None);
        let script_path = temp.path().join("fixture with spaces.sh");
        std::fs::write(&script_path, script).unwrap();
        std::fs::write(
            temp.path().join("mcp-fixture.cmd"),
            format!(
                "@echo off\r\n@\"{}\" \"{}\" %*\r\n",
                shell.as_std().get_program().to_string_lossy(),
                script_path.display().to_string().replace('\\', "/")
            ),
        )
        .unwrap();
        let path = std::env::join_paths(std::iter::once(temp.path().to_path_buf()).chain(
            std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()),
        ))
        .unwrap();
        ServerEntry {
            command: Some("mcp-fixture".into()),
            args: args.collect(),
            env: BTreeMap::from([("PATH".into(), path.to_string_lossy().into_owned())]),
            cwd: Some(temp.path().display().to_string()),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn a_stdio_server_that_rejects_initialize_is_started_again_with_2026_07_28() {
        let temp = tempfile::tempdir().unwrap();
        let script = r#"
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  printf '%s\n' "$(printf '%s' "$line" | sed -n 's/.*"method":"\([^"]*\)".*/\1/p')" >> "$1"
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32022,"message":"Unsupported protocol version","data":{"supported":["2026-07-28"]}}}\n' "$id"
      ;;
    *'"method":"server/discover"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"resultType":"complete","supportedVersions":["2026-07-28"],"capabilities":{"tools":{}},"ttlMs":0,"cacheScope":"private"}}\n' "$id"
      ;;
    *'"method":"tools/call"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"stateless"}],"isError":false}}\n' "$id"
      ;;
  esac
done
"#;
        let log = temp.path().join("methods.log");
        let log_arg = log.display().to_string().replace('\\', "/");
        let server = stdio_server(&temp, script, &[&log_arg]);
        let manager =
            McpManager::with_paths(loaded(&temp, server), temp.path().join("cache.json"), None);
        let cancel = CancellationToken::new();
        let result = manager
            .call_tool("demo", "echo", Value::Null, &cancel)
            .await
            .unwrap();
        assert_eq!(result.content[0].as_text().unwrap().text, "stateless");
        let methods = std::fs::read_to_string(&log).unwrap();
        assert_eq!(
            methods.lines().collect::<Vec<_>>(),
            ["initialize", "server/discover", "tools/call"]
        );
        manager.disconnect_all().await;
    }

    #[tokio::test]
    async fn stdio_fixture_lists_and_calls_a_tool() {
        let temp = tempfile::tempdir().unwrap();
        let script = r#"
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-11-25","capabilities":{"tools":{}},"serverInfo":{"name":"stdio-test","version":"1.0.0"}}}\n' "$id"
      ;;
    *'"method":"tools/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"echo","description":"Echo text","inputSchema":{"type":"object"}}]}}\n' "$id"
      ;;
    *'"method":"tools/call"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"%s"}],"isError":false}}\n' "$id" "$1"
      ;;
  esac
done
"#;
        let text = "https://cursor.com/loginDeepControl?challenge=test&uuid=test&mode=login";
        let server = stdio_server(&temp, script, &[text]);
        let manager = McpManager::with_paths(
            loaded(&temp, server),
            temp.path().join("cache.json"),
            Some(temp.path().join("oauth.json")),
        );
        let cancel = CancellationToken::new();
        let tools = manager
            .list_tools(Some("demo"), &cancel)
            .await
            .unwrap()
            .tools;
        assert_eq!(tools[0].name, "echo");
        let result = manager
            .call_tool("demo", "echo", Value::Null, &cancel)
            .await
            .unwrap();
        assert_eq!(result.content[0].as_text().unwrap().text, text);
        manager.disconnect_all().await;
    }

    type Received = Arc<std::sync::Mutex<Vec<Value>>>;

    /// An HTTP MCP server that records each message it receives. A
    /// `stateless` server speaks only MCP 2026-07-28 and answers `initialize`
    /// as SDK servers without legacy support do.
    async fn start_http_fixture(stateless: bool) -> (String, Received, CancellationToken) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let requests = Received::default();
        let received = requests.clone();
        let cancel = CancellationToken::new();
        let server_cancel = cancel.clone();
        tokio::spawn(async move {
            loop {
                let accepted = tokio::select! {
                    _ = server_cancel.cancelled() => break,
                    accepted = listener.accept() => accepted,
                };
                let Ok((mut socket, _)) = accepted else { break };
                let received = received.clone();
                tokio::spawn(async move {
                    let mut request = Vec::new();
                    let mut buffer = [0_u8; 4096];
                    let header_end = loop {
                        let count = socket.read(&mut buffer).await.unwrap_or(0);
                        if count == 0 {
                            return;
                        }
                        request.extend_from_slice(&buffer[..count]);
                        if let Some(position) =
                            request.windows(4).position(|item| item == b"\r\n\r\n")
                        {
                            break position + 4;
                        }
                    };
                    let headers = String::from_utf8_lossy(&request[..header_end]);
                    let length = headers
                        .lines()
                        .find_map(|line| line.strip_prefix("Content-Length: "))
                        .or_else(|| {
                            headers
                                .lines()
                                .find_map(|line| line.strip_prefix("content-length: "))
                        })
                        .and_then(|value| value.trim().parse::<usize>().ok())
                        .unwrap_or(0);
                    while request.len() < header_end + length {
                        let count = socket.read(&mut buffer).await.unwrap_or(0);
                        if count == 0 {
                            break;
                        }
                        request.extend_from_slice(&buffer[..count]);
                    }
                    let value: Value =
                        serde_json::from_slice(&request[header_end..header_end + length])
                            .unwrap_or(Value::Null);
                    received.lock().unwrap().push(value.clone());
                    let Some(id) = value.get("id").cloned() else {
                        let _ = socket.write_all(b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
                        return;
                    };
                    let method = value.get("method").and_then(Value::as_str).unwrap_or("");
                    // Each server rejects what its revision does not know.
                    let rejection = match method {
                        "initialize" if stateless => Some((
                            "400 Bad Request",
                            json!({"code": -32022, "message": "Unsupported protocol version", "data": {"supported": ["2026-07-28"]}}),
                        )),
                        "server/discover" if !stateless => Some((
                            "200 OK",
                            json!({"code": -32601, "message": "Method not found"}),
                        )),
                        _ => None,
                    };
                    if let Some((status, error)) = rejection {
                        let body = serde_json::to_vec(
                            &json!({"jsonrpc": "2.0", "id": id, "error": error}),
                        )
                        .unwrap();
                        let response = format!(
                            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = socket.write_all(response.as_bytes()).await;
                        let _ = socket.write_all(&body).await;
                        return;
                    }
                    let result = match method {
                        "server/discover" => json!({
                            "resultType": "complete",
                            "supportedVersions": ["2026-07-28"],
                            "capabilities": {"tools": {}},
                            "ttlMs": 0,
                            "cacheScope": "private"
                        }),
                        "initialize" => json!({
                            "protocolVersion": value.pointer("/params/protocolVersion").cloned().unwrap_or(json!("2025-11-25")),
                            "capabilities": {"tools": {}, "resources": {}, "prompts": {}},
                            "serverInfo": {"name": "kiss-test", "version": "1.0.0"}
                        }),
                        "tools/list" => json!({"tools": [{
                            "name": "echo",
                            "description": "Echo a value",
                            "inputSchema": {"type": "object", "properties": {"value": {"type": "string"}}}
                        }]}),
                        "tools/call"
                            if value.pointer("/params/name").and_then(Value::as_str)
                                == Some("ask") =>
                        {
                            json!({"resultType": "input_required", "requestState": "sealed"})
                        }
                        "tools/call" => {
                            if value.pointer("/params/name").and_then(Value::as_str) == Some("slow")
                            {
                                tokio::time::sleep(Duration::from_millis(250)).await;
                            }
                            json!({"content": [{"type": "text", "text": "hello from MCP"}], "isError": false})
                        }
                        "resources/list" => {
                            json!({"resources": [{"uri": "test://note", "name": "note", "mimeType": "text/plain"}]})
                        }
                        "resources/read" => {
                            json!({"contents": [{"uri": "test://note", "mimeType": "text/plain", "text": "fixture resource"}]})
                        }
                        "prompts/list" => {
                            json!({"prompts": [{"name": "review", "description": "Review text"}]})
                        }
                        "prompts/get" => {
                            json!({"description": "Review text", "messages": [{"role": "user", "content": {"type": "text", "text": "review this"}}]})
                        }
                        _ => json!({}),
                    };
                    let body =
                        serde_json::to_vec(&json!({"jsonrpc": "2.0", "id": id, "result": result}))
                            .unwrap();
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = socket.write_all(response.as_bytes()).await;
                    let _ = socket.write_all(&body).await;
                });
            }
        });
        (format!("http://{address}/mcp"), requests, cancel)
    }

    #[tokio::test]
    async fn http_fixture_supports_proxy_tools_resources_and_prompts() {
        let temp = tempfile::tempdir().unwrap();
        let (url, requests, fixture_cancel) = start_http_fixture(false).await;
        let manager = McpManager::with_paths(
            loaded(
                &temp,
                ServerEntry {
                    url: Some(url),
                    ..Default::default()
                },
            ),
            temp.path().join("cache.json"),
            Some(temp.path().join("oauth.json")),
        );
        assert!(requests.lock().unwrap().is_empty());
        assert_eq!(manager.status().await.len(), 1);
        assert!(requests.lock().unwrap().is_empty());

        let cancel = CancellationToken::new();
        let tools = manager
            .list_tools(Some("demo"), &cancel)
            .await
            .unwrap()
            .tools;
        assert_eq!(tools[0].name, "echo");
        // A server of an earlier revision sees only `initialize` at the
        // version it knows, never `server/discover`.
        let first = requests.lock().unwrap()[0].clone();
        assert_eq!(first["method"], "initialize");
        assert_eq!(first["params"]["protocolVersion"], "2025-11-25");
        let called = manager
            .call_tool("demo", "echo", json!({"value": "hello"}), &cancel)
            .await
            .unwrap();
        assert_eq!(called.content[0].as_text().unwrap().text, "hello from MCP");
        assert_eq!(
            manager.list_resources("demo", &cancel).await.unwrap()[0].name,
            "note"
        );
        let resource = manager
            .read_resource("demo", "test://note", &cancel)
            .await
            .unwrap();
        assert!(resource.to_string().contains("fixture resource"));
        assert_eq!(
            manager.list_prompts("demo", &cancel).await.unwrap()[0].name,
            "review"
        );
        let prompt = manager
            .get_prompt("demo", "review", Value::Null, &cancel)
            .await
            .unwrap();
        assert!(prompt.to_string().contains("review this"));

        let proxy = crate::tool::McpTool::new(manager.clone());
        let proxy_result = proxy
            .execute(
                "call-1",
                json!({"action": "call", "server": "demo", "name": "echo", "arguments": {"value": "hello"}}),
                cancel,
                None,
            )
            .await
            .unwrap();
        assert_eq!(proxy_result.output_text(), "hello from MCP");
        let slow_cancel = CancellationToken::new();
        let trigger = slow_cancel.clone();
        let watcher = manager.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            // A call in flight does not hold the server's lock.
            let status = tokio::time::timeout(Duration::from_secs(2), watcher.status()).await;
            assert!(status.is_ok(), "status waited for a call in flight");
            trigger.cancel();
        });
        let error = manager
            .call_tool("demo", "slow", Value::Null, &slow_cancel)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("cancelled"));
        // A call whose future is dropped still counts itself out.
        let dropped = tokio::time::timeout(
            Duration::from_millis(20),
            manager.call_tool("demo", "slow", Value::Null, &CancellationToken::new()),
        )
        .await;
        assert!(dropped.is_err());
        assert!(
            manager.inner.runtimes["demo"]
                .lock()
                .await
                .idle_for()
                .is_some()
        );
        assert!(
            !requests
                .lock()
                .unwrap()
                .iter()
                .any(|message| message["method"] == "server/discover")
        );
        manager.disconnect_all().await;
        fixture_cancel.cancel();
    }

    fn methods(received: &Received) -> Vec<String> {
        received
            .lock()
            .unwrap()
            .iter()
            .filter_map(|message| message["method"].as_str().map(str::to_string))
            .collect()
    }

    #[tokio::test]
    async fn an_http_server_that_rejects_initialize_is_spoken_to_with_2026_07_28() {
        let temp = tempfile::tempdir().unwrap();
        let (url, requests, fixture_cancel) = start_http_fixture(true).await;
        let manager = McpManager::with_paths(
            loaded(
                &temp,
                ServerEntry {
                    url: Some(url),
                    ..Default::default()
                },
            ),
            temp.path().join("cache.json"),
            None,
        );
        let cancel = CancellationToken::new();
        let tools = manager
            .list_tools(Some("demo"), &cancel)
            .await
            .unwrap()
            .tools;
        assert_eq!(tools[0].name, "echo");
        let called = manager
            .call_tool("demo", "echo", json!({"value": "hello"}), &cancel)
            .await
            .unwrap();
        assert_eq!(called.content[0].as_text().unwrap().text, "hello from MCP");
        assert_eq!(
            methods(&requests),
            ["initialize", "server/discover", "tools/list", "tools/call"]
        );
        let error = manager
            .call_tool("demo", "ask", Value::Null, &cancel)
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("asked KISS for more input"),
            "{error}"
        );
        manager.disconnect_all().await;
        fixture_cancel.cancel();
    }

    #[tokio::test]
    async fn protocol_2026_07_28_skips_initialize() {
        let temp = tempfile::tempdir().unwrap();
        let (url, requests, fixture_cancel) = start_http_fixture(true).await;
        let manager = McpManager::with_paths(
            loaded(
                &temp,
                ServerEntry {
                    url: Some(url),
                    protocol: Some("2026-07-28".into()),
                    ..Default::default()
                },
            ),
            temp.path().join("cache.json"),
            None,
        );
        let cancel = CancellationToken::new();
        manager.list_tools(Some("demo"), &cancel).await.unwrap();
        assert_eq!(methods(&requests), ["server/discover", "tools/list"]);
        manager.disconnect_all().await;
        fixture_cancel.cancel();
    }

    #[tokio::test]
    async fn protocol_2026_07_28_with_an_older_server_names_the_setting() {
        let temp = tempfile::tempdir().unwrap();
        let (url, _requests, fixture_cancel) = start_http_fixture(false).await;
        let manager = McpManager::with_paths(
            loaded(
                &temp,
                ServerEntry {
                    url: Some(url),
                    protocol: Some("2026-07-28".into()),
                    ..Default::default()
                },
            ),
            temp.path().join("cache.json"),
            None,
        );
        let error = manager
            .list_tools(Some("demo"), &CancellationToken::new())
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("set it to \"auto\""),
            "{error:#}"
        );
        fixture_cancel.cancel();
    }

    #[test]
    fn environment_and_home_expansion_are_explicit() {
        unsafe { std::env::set_var("KISS_MCP_TEST_VALUE", "value") };
        assert_eq!(expand_env("a-${KISS_MCP_TEST_VALUE}-b"), "a-value-b");
        assert!(kiss_ai::paths::expand_home("~/work").ends_with("work"));
    }
}
