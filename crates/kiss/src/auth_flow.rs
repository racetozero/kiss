//! Browser authentication shared by CLI and interactive mode.

use anyhow::{Context as _, Result};
use std::time::Duration;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio_util::sync::CancellationToken;

pub async fn login_browser(
    provider: &str,
    cancel: &CancellationToken,
    show_url: impl FnOnce(&str),
) -> Result<()> {
    let credential = match provider {
        "openai" => {
            let id = kiss_coding::settings::Settings::get_or_create_device_id()?;
            kiss_ai::auth::openai_codex::login_browser(
                &kiss_ai::auth::openai_codex::OAuthConfig::chatgpt(Some(id)),
                cancel,
                show_url,
            )
            .await?
        }
        "openai-codex" => {
            kiss_ai::auth::openai_codex::login_browser(&Default::default(), cancel, show_url)
                .await?
        }
        "anthropic" => {
            kiss_ai::auth::anthropic::login_browser(&Default::default(), cancel, show_url).await?
        }
        "cursor" => {
            kiss_ai::auth::cursor::login_browser(&Default::default(), cancel, show_url).await?
        }
        "openrouter" => {
            kiss_ai::auth::openrouter::login_browser(&Default::default(), cancel, show_url).await?
        }
        "radius" => {
            kiss_ai::auth::radius::login_browser(&Default::default(), cancel, show_url).await?
        }
        kiss_ai::auth::google_ai_ultra::PROVIDER => {
            kiss_ai::auth::google_ai_ultra::login_browser(&Default::default(), cancel, show_url)
                .await?
        }
        _ => anyhow::bail!("{provider} does not provide browser authentication"),
    };
    kiss_ai::auth::store_oauth(provider, credential)
}

pub fn open_browser(url: &str) -> bool {
    // The platform URL handler would also run `file:` URLs and custom
    // protocol handlers. Open only web URLs.
    if !url::Url::parse(url).is_ok_and(|url| matches!(url.scheme(), "http" | "https")) {
        return false;
    }
    #[cfg(target_os = "windows")]
    if std::env::var_os("SSH_CONNECTION").is_some()
        || std::env::var_os("SSH_TTY").is_some()
        || std::env::var("SESSIONNAME").is_ok_and(|name| name.eq_ignore_ascii_case("Services"))
    {
        return false;
    }
    #[cfg(target_os = "macos")]
    let mut command = std::process::Command::new("open");
    #[cfg(target_os = "linux")]
    let mut command = {
        if std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
            return false;
        }
        std::process::Command::new("xdg-open")
    };
    #[cfg(target_os = "windows")]
    let mut command = {
        // Avoid cmd.exe: it treats '&' in authentication URLs as command separators.
        let mut command = std::process::Command::new("rundll32.exe");
        command.arg("url.dll,FileProtocolHandler");
        command
    };
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    return false;

    command.arg(url).spawn().is_ok()
}

/// Start an MCP server's OAuth sign-in: refuse a server that uses a
/// provider login (`login_command` names how to sign in to that provider),
/// finish a client-credentials grant directly, and otherwise discover the
/// authorization server and return the pending browser sign-in.
pub async fn begin_mcp_login(
    name: &str,
    server: &kiss_mcp::ServerEntry,
    login_command: &str,
    cancel: &CancellationToken,
) -> Result<Option<kiss_mcp::PendingLogin>> {
    if let Some(provider) = server.auth_provider() {
        anyhow::bail!(
            "MCP server `{name}` uses your `{provider}` login and has no separate OAuth sign-in. Run {login_command} {provider} instead"
        )
    }
    let url = server
        .url
        .as_deref()
        .with_context(|| format!("MCP server `{name}` is a stdio server and does not use OAuth"))?;
    let oauth = server.oauth.clone().unwrap_or_default();
    if oauth.grant_type == kiss_mcp::OAuthGrantType::ClientCredentials {
        kiss_mcp::login_client_credentials(name, url, &oauth).await?;
        return Ok(None);
    }
    let challenge = tokio::select! {
        result = tokio::time::timeout(
            Duration::from_secs(15),
            kiss_mcp::probe_oauth_challenge(server),
        ) => result.context("MCP OAuth discovery timed out")??,
        _ = cancel.cancelled() => anyhow::bail!("cancelled"),
    };
    Ok(Some(
        kiss_mcp::begin_login(name, url, &oauth, challenge.as_deref()).await?,
    ))
}

/// A listener for an OAuth redirect to this machine, or `None` when the
/// redirect goes elsewhere and the user must paste it.
pub async fn callback_listener(redirect_uri: &str) -> Result<Option<tokio::net::TcpListener>> {
    let uri = url::Url::parse(redirect_uri)?;
    let Some(host) = uri.host_str() else {
        return Ok(None);
    };
    if !matches!(host, "localhost" | "127.0.0.1" | "::1") {
        return Ok(None);
    }
    let port = uri
        .port_or_known_default()
        .context("OAuth redirect URI has no port")?;
    let address = if host == "::1" {
        format!("[::1]:{port}")
    } else {
        format!("127.0.0.1:{port}")
    };
    Ok(Some(tokio::net::TcpListener::bind(address).await?))
}

pub async fn receive_callback(
    listener: tokio::net::TcpListener,
    redirect_uri: &str,
) -> Result<String> {
    let base = url::Url::parse(redirect_uri)?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(600);
    loop {
        let (mut socket, _) = tokio::time::timeout_at(deadline, listener.accept())
            .await
            .context("MCP OAuth callback timed out after 10 minutes. Run the login again and finish it in the browser")??;
        let mut buffer = vec![0_u8; 16 * 1024];
        let length = socket.read(&mut buffer).await.unwrap_or(0);
        // Any local process can connect. A request that is not a callback
        // gets 400 and does not end the login.
        let callback = std::str::from_utf8(&buffer[..length])
            .ok()
            .and_then(|request| request.lines().next())
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|target| base.join(target).ok());
        let Some(callback) = callback else {
            let _ = socket
                .write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Type: text/plain; charset=utf-8\r\nConnection: close\r\n\r\nBad request")
                .await;
            continue;
        };
        socket
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nConnection: close\r\n\r\n<!doctype html><title>KISS MCP login</title><p>Login is complete. You can close this page.</p>",
            )
            .await?;
        return Ok(callback.to_string());
    }
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn a_request_that_is_not_a_url_gets_400_and_the_login_keeps_waiting() {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let redirect = format!("http://{address}/callback");
        let waiting = tokio::spawn({
            let redirect = redirect.clone();
            async move { super::receive_callback(listener, &redirect).await }
        });
        let send = |request: &'static str| async move {
            let mut socket = tokio::net::TcpStream::connect(address).await.unwrap();
            socket.write_all(request.as_bytes()).await.unwrap();
            let mut response = String::new();
            socket.read_to_string(&mut response).await.unwrap();
            response
        };
        assert!(
            send("GET http://[::1 HTTP/1.1\r\n\r\n")
                .await
                .starts_with("HTTP/1.1 400")
        );
        assert!(
            send("GET /callback?code=c&state=s HTTP/1.1\r\n\r\n")
                .await
                .starts_with("HTTP/1.1 200")
        );
        assert_eq!(
            waiting.await.unwrap().unwrap(),
            format!("http://{address}/callback?code=c&state=s")
        );
    }

    #[test]
    fn browser_opens_only_web_urls() {
        for url in [
            "file:///Applications/Calculator.app",
            "javascript:alert(1)",
            "x-custom:run",
            "/etc/passwd",
        ] {
            assert!(!super::open_browser(url), "{url}");
        }
    }
}
