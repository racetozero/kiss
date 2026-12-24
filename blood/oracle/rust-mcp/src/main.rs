//! Runs the steps of an oracle case against the Rust crates `kiss-mcp` and `kiss-webmcp`, and
//! prints one line for each step. `blood/oracle/mcp-cases` does the same with the Blood packages.

use anyhow::{Context as _, Result, bail};
use kiss_agent::tool::AgentTool as _;
use kiss_mcp::{ConfigScope, McpManager, McpTool, ServerEntry, config};
use kiss_webmcp::{WebMcpConfig, WebMcpManager};
use serde_json::{Value, json};
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

struct World {
    cwd: PathBuf,
    trusted: bool,
    mcp: Option<McpManager>,
    web: Option<WebMcpManager>,
}

fn text<'a>(step: &'a Value, key: &str) -> &'a str {
    step.get(key).and_then(Value::as_str).unwrap_or("")
}

fn scope(step: &Value) -> ConfigScope {
    if text(step, "scope") == "project" {
        ConfigScope::Project
    } else {
        ConfigScope::User
    }
}

/// Runs `call` with a token that is cancelled after `cancel_ms`, and drops it after `drop_ms`.
async fn bounded<T>(step: &Value, call: impl AsyncFnOnce(CancellationToken) -> Result<T>) -> Result<T> {
    let cancel = CancellationToken::new();
    if let Some(ms) = step.get("cancel_ms").and_then(Value::as_u64) {
        let trigger = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(ms)).await;
            trigger.cancel();
        });
    }
    match step.get("drop_ms").and_then(Value::as_u64) {
        Some(ms) => match tokio::time::timeout(Duration::from_millis(ms), call(cancel)).await {
            Ok(result) => result,
            Err(_) => bail!("dropped"),
        },
        None => call(cancel).await,
    }
}

fn tool_result(result: kiss_agent::ToolResult) -> Result<Value> {
    Ok(json!({
        "content": serde_json::to_value(result.content)?,
        "details": result.details,
        "is_error": result.is_error,
    }))
}

impl World {
    fn load(&self) -> Result<kiss_mcp::LoadedConfig> {
        config::load(&self.cwd, self.trusted)
    }

    fn server(&self, step: &Value) -> Result<ServerEntry> {
        let name = text(step, "server");
        self.load()?
            .config
            .mcp_servers
            .get(name)
            .cloned()
            .with_context(|| format!("no server {name}"))
    }

    fn mcp(&mut self) -> Result<McpManager> {
        if self.mcp.is_none() {
            self.mcp = Some(McpManager::new(self.load()?)?);
        }
        Ok(self.mcp.clone().unwrap())
    }

    async fn run(&mut self, step: &Value) -> Result<Value> {
        match text(step, "op") {
            "parallel" => {
                let manager = self.mcp()?;
                let web = self.web.clone();
                let cwd = self.cwd.clone();
                let trusted = self.trusted;
                let mut tasks = Vec::new();
                for step in step["steps"].as_array().into_iter().flatten() {
                    let step = step.clone();
                    let mut world = World { cwd: cwd.clone(), trusted, mcp: Some(manager.clone()), web: web.clone() };
                    tasks.push(tokio::spawn(async move { shown(step_boxed(&mut world, &step).await) }));
                }
                let mut lines = Vec::new();
                for task in tasks {
                    lines.push(Value::String(task.await?));
                }
                Ok(Value::Array(lines))
            }
            "sleep" => {
                tokio::time::sleep(Duration::from_millis(step["ms"].as_u64().unwrap_or(0))).await;
                Ok(Value::Null)
            }
            "tool" => {
                let tool = McpTool::new(self.mcp()?);
                let args = step["args"].clone();
                tool_result(bounded(step, async |cancel| tool.execute("id", args, cancel, None).await).await?)
            }
            "description" => Ok(json!(McpTool::new(self.mcp()?).description())),
            "schema" => Ok(json!([McpTool::new(self.mcp()?).parameters(), WebMcpManager::new(WebMcpConfig::default()).agent_tool().parameters(), WebMcpManager::new(WebMcpConfig::default()).agent_tool().description()])),
            "cached" => Ok(serde_json::to_value(self.mcp()?.cached_tools().await)?),
            "disconnect" => Ok(json!(self.mcp()?.disconnect(text(step, "server")).await?)),
            "disconnect_all" => {
                self.mcp()?.disconnect_all().await;
                Ok(Value::Null)
            }
            "reload" => {
                self.mcp = None;
                Ok(Value::Null)
            }
            "probe" => Ok(json!(kiss_mcp::probe_oauth_challenge(&self.server(step)?).await?)),
            "login" => {
                let server = self.server(step)?;
                let name = text(step, "server");
                let url = server.url.clone().context("no url")?;
                let oauth = server.oauth.clone().unwrap_or_default();
                let challenge = if step["probe"] == true {
                    kiss_mcp::probe_oauth_challenge(&server).await?
                } else {
                    step.get("challenge").and_then(Value::as_str).map(str::to_string)
                };
                let pending = kiss_mcp::begin_login(name, &url, &oauth, challenge.as_deref()).await?;
                let address = url::Url::parse(&pending.authorization_url)?;
                let find = |key: &str| {
                    address.query_pairs().find(|(name, _)| name == key).map(|(_, value)| value.into_owned()).unwrap_or_default()
                };
                let shown = pending
                    .authorization_url
                    .replace(&find("state"), "STATE")
                    .replace(&find("code_challenge"), "CHALLENGE");
                let shape = json!([find("state").len(), find("code_challenge").len(), pending.redirect_uri]);
                if let Some(callback) = step.get("callback").and_then(Value::as_str) {
                    let callback = callback.replace("{redirect}", &pending.redirect_uri).replace("{state}", &find("state"));
                    let done = kiss_mcp::finish_login(pending, &callback).await;
                    return Ok(json!([shown, shape, done.map_or_else(|error| format!("{error:#}"), |()| "saved".into())]));
                }
                Ok(json!([shown, shape]))
            }
            "client_credentials" => {
                let server = self.server(step)?;
                let url = server.url.clone().context("no url")?;
                kiss_mcp::login_client_credentials(text(step, "server"), &url, &server.oauth.clone().unwrap_or_default()).await?;
                Ok(json!("saved"))
            }
            "has_credentials" => Ok(json!(kiss_mcp::has_credentials(text(step, "server"), text(step, "url")).await?)),
            "logout" => Ok(json!(kiss_mcp::logout(text(step, "server"), text(step, "url")).await?)),
            "config" => {
                let loaded = self.load()?;
                let servers = loaded
                    .config
                    .mcp_servers
                    .iter()
                    .map(|(name, server)| {
                        json!({
                            "name": name,
                            "entry": server,
                            "redacted": server.redacted(),
                            "auth": format!("{:?} {:?}", server.auth_mode(), server.auth_provider()),
                            "scope": format!("{:?}", loaded.writable_scope(name)),
                            "sources": loaded.source_labels(name),
                        })
                    })
                    .collect::<Vec<_>>();
                Ok(json!({"enabled": loaded.enabled_server_count(), "extra": loaded.config.extra, "servers": servers}))
            }
            "add" => {
                let server: ServerEntry = serde_json::from_value(step["entry"].clone())?;
                config::add_server(&self.load()?.paths, scope(step), text(step, "server"), server)?;
                Ok(Value::Null)
            }
            "remove" => Ok(json!(config::remove_server(&self.load()?.paths, scope(step), text(step, "server"))?)),
            "disable" => {
                let loaded = self.load()?;
                let name = text(step, "server");
                config::edit_server(&loaded.paths, scope(step), name, loaded.config.mcp_servers.get(name), |entry| {
                    entry.disabled = step["value"] == true;
                    Ok(())
                })?;
                Ok(Value::Null)
            }
            "validate" => {
                let server: ServerEntry = serde_json::from_value(step["entry"].clone())?;
                server.validate(text(step, "server"))?;
                Ok(json!(server))
            }
            "redact_url" => Ok(json!(config::redact_url(text(step, "url")))),
            "pairs" => {
                let values = step["values"].as_array().into_iter().flatten().filter_map(Value::as_str).map(String::from).collect::<Vec<_>>();
                Ok(json!(config::parse_pairs(&values, "--env")?))
            }
            "file" => Ok(json!(std::fs::read_to_string(self.home().join(text(step, "path")))?)),
            "web" => {
                let strings = |key: &str| {
                    step.get(key).and_then(Value::as_array).map(|list| list.iter().filter_map(Value::as_str).map(String::from).collect::<Vec<_>>())
                };
                self.web = Some(WebMcpManager::new(WebMcpConfig {
                    allowed_origins: strings("allowed"),
                    disallowed_origins: strings("disallowed").unwrap_or_default(),
                    cdp: step.get("cdp").cloned(),
                }));
                Ok(Value::Null)
            }
            "web_connect" => Ok(serde_json::to_value(self.web.clone().context("no web")?.connect().await?)?),
            "web_disconnect" => {
                self.web.clone().context("no web")?.disconnect().await;
                Ok(Value::Null)
            }
            "web_connected" => Ok(json!(self.web.clone().context("no web")?.is_connected().await)),
            "web_tool" => {
                let tool = self.web.clone().context("no web")?.agent_tool();
                let args = step["args"].clone();
                tool_result(bounded(step, async |cancel| tool.execute("id", args, cancel, None).await).await?)
            }
            other => bail!("unknown op {other}"),
        }
    }

    fn home(&self) -> PathBuf {
        PathBuf::from(std::env::var("HOME").unwrap())
    }
}

fn step_boxed<'a>(world: &'a mut World, step: &'a Value) -> Pin<Box<dyn Future<Output = Result<Value>> + Send + 'a>> {
    Box::pin(world.run(step))
}

fn shown(result: Result<Value>) -> String {
    match result {
        Ok(value) => format!("ok {value}"),
        Err(error) => format!("error {error:#}"),
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let case: Value = serde_json::from_str(&std::fs::read_to_string(std::env::args().nth(1).context("case file")?)?)?;
    let mut world = World {
        cwd: PathBuf::from(text(&case, "cwd")),
        trusted: case["trusted"] == true,
        mcp: None,
        web: None,
    };
    for step in case["steps"].as_array().into_iter().flatten() {
        let line = shown(step_boxed(&mut world, step).await);
        println!("{} {line}", text(step, "op"));
    }
    if let Some(manager) = world.mcp.take() {
        manager.disconnect_all().await;
    }
    if let Some(web) = world.web.take() {
        web.disconnect().await;
    }
    Ok(())
}
