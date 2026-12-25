//! Sign-in to a tool server with OAuth 2.1: the browser login with PKCE, the login of a program with
//! its own secret, and the use of a saved login.

mod addresses;
mod discovery;
mod exchange;
mod store;
mod token;

pub use store::{FileCredentialStore, StoredCredentials, TokenResponse, has_credentials, logout};
pub(crate) use token::SignIn;

use crate::config::{ClientRegistration, OAuthConfig, OAuthGrantType, is_document_url};
use anyhow::{Context as _, Result, anyhow, bail};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use discovery::{Discovery, Metadata};
use kiss_net::{HeaderMap, HeaderValue, header};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest as _, Sha256};
use std::collections::BTreeMap;
use std::path::PathBuf;
use token::{ClientIdentity, TokenError};
use url::Url;

const DEFAULT_REDIRECT_URI: &str = "http://127.0.0.1:3118/callback";

/// A browser login that waits for its answer.
pub struct PendingLogin {
    sign_in: SignIn,
    /// The random text that the browser must bring back.
    state: String,
    /// The secret whose hash went out with the URL.
    verifier: String,
    scopes: Vec<String>,
    pub authorization_url: String,
    pub redirect_uri: String,
}

impl std::fmt::Debug for PendingLogin {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PendingLogin")
            .field("authorization_url", &self.authorization_url)
            .field("redirect_uri", &self.redirect_uri)
            .finish_non_exhaustive()
    }
}

/// Begins a browser login. `challenge` is what [`crate::probe_oauth_challenge`] answered. The user
/// opens the URL of the result, and [`finish_login`] gets the address that the browser is sent to.
pub async fn begin_login(
    server_name: &str,
    server_url: &str,
    oauth: &OAuthConfig,
    challenge: Option<&str>,
) -> Result<PendingLogin> {
    begin_login_with_path(server_name, server_url, oauth, challenge, None).await
}

async fn begin_login_with_path(
    server_name: &str,
    server_url: &str,
    oauth: &OAuthConfig,
    challenge: Option<&str>,
    credential_path: Option<PathBuf>,
) -> Result<PendingLogin> {
    if oauth.grant_type != OAuthGrantType::AuthorizationCode {
        bail!("MCP server `{server_name}` does not use authorization_code login")
    }
    let redirect_uri = oauth
        .redirect_uri
        .clone()
        .unwrap_or_else(|| DEFAULT_REDIRECT_URI.to_string());
    let base = parse_server_url(server_url)?;
    let store = FileCredentialStore::open(credential_path, server_name, server_url)?;
    let mut discovery = Discovery::new(&base, oauth.skip_issuer_metadata_validation);
    let metadata = match &oauth.auth_server_metadata_url {
        Some(url) => fetch_metadata(server_name, url).await?,
        None => discovery
            .run(challenge)
            .await
            .context("discover the MCP OAuth authorization server")?,
    };
    // KISS opens the authorization URL with the platform URL handler, which
    // would also run `file:` URLs and custom protocol handlers.
    for (field, url) in [
        (
            "authorization_endpoint",
            Some(&metadata.authorization_endpoint),
        ),
        ("token_endpoint", Some(&metadata.token_endpoint)),
        (
            "registration_endpoint",
            metadata.registration_endpoint.as_ref(),
        ),
    ] {
        if let Some(url) = url
            && !Url::parse(url).is_ok_and(|url| matches!(url.scheme(), "http" | "https"))
        {
            bail!(
                "the authorization server of MCP server `{server_name}` sent {field} {url:?}, which is not an http or https URL. KISS does not open it. Ask the server owner to fix the OAuth metadata, or set oauth.authServerMetadataUrl to a correct document"
            )
        }
    }
    let cimd_supported = metadata.claims("client_id_metadata_document_supported");
    let use_cimd = match oauth.client_registration {
        ClientRegistration::Cimd if !cimd_supported => bail!(
            "the authorization server of MCP server `{server_name}` does not support Client ID Metadata Documents. Set oauth.clientRegistration to \"auto\" or \"dcr\" to use dynamic client registration"
        ),
        ClientRegistration::Cimd => true,
        ClientRegistration::Auto => {
            cimd_supported && oauth.client_name.is_none() && oauth.redirect_uri.is_none()
        }
        ClientRegistration::Dcr => false,
    };
    let scopes = choose_scopes(oauth, &discovery, &metadata);
    let client = async {
        let document = oauth.client_metadata_url.as_deref().filter(|_| use_cimd);
        let client =
            choose_client(&base, &metadata, oauth, document, &redirect_uri, &scopes).await?;
        metadata.check_endpoints()?;
        if let Err(error) = Url::parse(&redirect_uri) {
            bail!("OAuth error: Invalid re URL: {error}")
        }
        metadata.check_code_flow()?;
        Ok(client)
    }
    .await
    .context("start MCP OAuth authorization")?;

    let state = random_text::<16>();
    let verifier = random_text::<32>();
    let resource = discovery.resource.unwrap_or_else(|| base.to_string());
    let mut url = Url::parse(&metadata.authorization_endpoint)?;
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(&verifier));
    let scope = scopes.join(" ");
    url.query_pairs_mut()
        .extend_pairs([
            ("response_type", "code"),
            ("client_id", &client.id),
            ("state", &state),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
            ("redirect_uri", &redirect_uri),
        ])
        .extend_pairs((!scope.is_empty()).then_some(("scope", &scope)))
        .append_pair("resource", &resource);
    Ok(PendingLogin {
        authorization_url: add_authorization_params(url.as_str(), &oauth.authorization_params)?,
        sign_in: SignIn {
            base,
            store,
            metadata,
            client,
            resource,
        },
        state,
        verifier,
        scopes,
        redirect_uri,
    })
}

/// Ends a browser login with the address that the browser was sent to, and saves the tokens.
pub async fn finish_login(pending: PendingLogin, callback_url: &str) -> Result<()> {
    complete(&pending, callback_url.trim())
        .await
        .context("complete MCP OAuth authorization")
}

async fn complete(pending: &PendingLogin, callback_url: &str) -> Result<()> {
    let url = Url::parse(callback_url)
        .map_err(|error| anyhow!(error).context(format!("URL parse error: {error}")))?;
    let parameters: BTreeMap<_, _> = url.query_pairs().collect();
    let code = parameters
        .get("code")
        .context("OAuth authorization failed: Authorization callback missing code")?;
    let state = parameters
        .get("state")
        .context("OAuth authorization failed: Authorization callback missing state")?;
    if *state != pending.state {
        bail!("Internal error: Authorization state not found")
    }
    let sign_in = &pending.sign_in;
    let sends_issuer = sign_in
        .metadata
        .claims("authorization_response_iss_parameter_supported");
    match (&sign_in.metadata.issuer, parameters.get("iss")) {
        (Some(expected), Some(received)) if received != expected => {
            bail!("Authorization server issuer mismatch: expected {expected}, received {received}")
        }
        (Some(expected), None) if sends_issuer => {
            bail!("Authorization server response missing required issuer: expected {expected}")
        }
        (None, received) if received.is_some() || sends_issuer => bail!(
            "OAuth authorization failed: Authorization callback issuer cannot be validated because expected issuer was not recorded"
        ),
        _ => {}
    }
    let token = sign_in
        .request_token(
            &[
                ("grant_type", "authorization_code"),
                ("code", code),
                ("code_verifier", &pending.verifier),
            ],
            Some(&pending.redirect_uri),
        )
        .await
        .or_else(TokenError::second_look)
        .map_err(|error| anyhow!("OAuth token exchange failed: {error}"))?;
    let scopes = token.scopes().unwrap_or_else(|| pending.scopes.clone());
    sign_in.save(token, scopes).await
}

/// Signs in as a program, with the client id and secret of the settings.
pub async fn login_client_credentials(
    server_name: &str,
    server_url: &str,
    oauth: &OAuthConfig,
) -> Result<()> {
    if oauth.grant_type != OAuthGrantType::ClientCredentials {
        bail!("MCP server `{server_name}` does not use client_credentials")
    }
    let id = oauth
        .client_id
        .clone()
        .context("client_credentials needs clientId")?;
    let secret = oauth
        .client_secret
        .clone()
        .context("client_credentials needs clientSecret")?;
    let base = parse_server_url(server_url)?;
    let store = FileCredentialStore::open(None, server_name, server_url)?;
    // A configured document must be there, but the server's own documents decide.
    if let Some(url) = &oauth.auth_server_metadata_url {
        fetch_metadata(server_name, url).await?;
    }
    async {
        let metadata = Discovery::new(&base, oauth.skip_issuer_metadata_validation)
            .run(None)
            .await?;
        let secret_in_body = match metadata.auth_methods() {
            None => true,
            Some(methods) if methods.contains(&"client_secret_post") => true,
            Some(methods) if methods.contains(&"client_secret_basic") => false,
            Some(methods) => bail!(
                "Client credentials error: Authorization server does not support auth method 'client_secret_post'. Supported: {methods:?}"
            ),
        };
        metadata.check_endpoints()?;
        let sign_in = SignIn {
            base: base.clone(),
            store,
            metadata,
            client: ClientIdentity {
                id,
                secret: Some(secret),
                secret_in_body,
            },
            resource: server_url.to_string(),
        };
        let scope = oauth.scope.as_deref().unwrap_or_default();
        let scope = scope.split_whitespace().collect::<Vec<_>>().join(" ");
        let mut form = vec![("grant_type", "client_credentials")];
        if !scope.is_empty() {
            form.push(("scope", &scope));
        }
        let token = match sign_in.request_token(&form, None).await {
            Ok(token) => token,
            Err(error) => {
                let what = match error {
                    TokenError::Unreadable(_) => "parse error",
                    _ => "failed",
                };
                error.second_look().map_err(|error| {
                    anyhow!("Client credentials error: Token exchange {what}: {error}")
                })?
            }
        };
        let scopes = token.scopes().unwrap_or_default();
        sign_in.save(token, scopes).await
    }
    .await
    .context("authenticate MCP client credentials")
}

fn parse_server_url(url: &str) -> Result<Url> {
    Url::parse(url)
        .context("builder error")
        .context("HTTP error: builder error")
        .context("create MCP OAuth manager")
}

/// The scopes of the settings, or those that the server asked for, or all that its authorization
/// server knows.
fn choose_scopes(oauth: &OAuthConfig, discovery: &Discovery, metadata: &Metadata) -> Vec<String> {
    let known = metadata.scopes_supported.as_deref().unwrap_or_default();
    let mut scopes: Vec<String> = oauth
        .scope
        .iter()
        .flat_map(|scope| scope.split_whitespace())
        .map(str::to_string)
        .collect();
    if scopes.is_empty() {
        scopes = discovery.scopes();
    }
    if scopes.is_empty() {
        scopes = known.to_vec();
    }
    // Without it the authorization server may give no refresh token.
    let offline = "offline_access".to_string();
    if !scopes.is_empty() && known.contains(&offline) && !scopes.contains(&offline) {
        scopes.push(offline);
    }
    scopes
}

/// The client of the settings, or the metadata document at the URL `document`, or a new client.
async fn choose_client(
    base: &Url,
    metadata: &Metadata,
    oauth: &OAuthConfig,
    document: Option<&str>,
    redirect_uri: &str,
    scopes: &[String],
) -> Result<ClientIdentity> {
    let (id, secret) = if let Some(id) = &oauth.client_id {
        (id.clone(), oauth.client_secret.clone())
    } else if oauth.client_secret.is_some() {
        bail!(
            "Registration failed: client_secret was provided without a pre-registered client_id; pair with_client_secret with with_preregistered_client"
        )
    } else if let Some(document) = document {
        if !is_document_url(document) {
            bail!(
                "Registration failed: client_metadata_url must be a valid HTTPS URL with a non-root pathname, got: {document}"
            )
        }
        (document.to_string(), None)
    } else {
        let name = oauth.client_name.as_deref().unwrap_or("KISS MCP Client");
        register(base, metadata, name, redirect_uri, scopes)
            .await
            .map_err(|error| anyhow!("Registration failed: Dynamic registration failed: {error}"))?
    };
    let methods = metadata.auth_methods().unwrap_or_default();
    Ok(ClientIdentity {
        id,
        secret,
        secret_in_body: methods.contains(&"client_secret_post")
            && !methods.contains(&"client_secret_basic"),
    })
}

/// Registers this program at the authorization server (RFC 7591), and answers its id and secret.
async fn register(
    base: &Url,
    metadata: &Metadata,
    name: &str,
    redirect_uri: &str,
    scopes: &[String],
) -> Result<(String, Option<String>)> {
    #[derive(Deserialize)]
    struct Registration {
        client_id: String,
        client_secret: Option<String>,
        /// A reply without it is not a registration.
        #[serde(rename = "redirect_uris")]
        _redirect_uris: Vec<String>,
        #[serde(flatten)]
        _more: serde_json::Map<String, serde_json::Value>,
    }

    let endpoint = metadata
        .registration_endpoint
        .as_deref()
        .context("Registration failed: Dynamic client registration not supported")?;
    metadata.check_code_flow()?;
    let mut request = json!({
        "client_name": name,
        "redirect_uris": [redirect_uri],
        "grant_types": ["authorization_code", "refresh_token"],
        "token_endpoint_auth_method": "none",
        "response_types": ["code"],
    });
    if !scopes.is_empty() {
        request["scope"] = scopes.join(" ").into();
    }
    request["application_type"] = "native".into();
    let headers = HeaderMap::from_iter([(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    )]);
    let reply =
        exchange::post_following(base, &Url::parse(endpoint)?, headers, request.to_string())
            .await
            .map_err(|error| anyhow!("Registration failed: HTTP request error: {error}"))?;
    if !reply.status.is_success() {
        bail!(
            "Registration failed: HTTP {}: {}",
            reply.status,
            String::from_utf8_lossy(&reply.body)
        )
    }
    let registration: Registration = serde_json::from_slice(&reply.body)
        .map_err(|error| anyhow!("Registration failed: analyze response error: {error}"))?;
    let secret = registration
        .client_secret
        .filter(|secret| !secret.is_empty());
    Ok((registration.client_id, secret))
}

/// `N` random bytes as text.
fn random_text<const N: usize>() -> String {
    let mut bytes = [0_u8; N];
    rand::fill(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Fetch a configured RFC 8414 or OpenID Connect metadata document. It is
/// trusted as configured, so its issuer is not compared with the server URL.
async fn fetch_metadata(server_name: &str, url: &str) -> Result<Metadata> {
    let response = kiss_ai::stream::http_client()
        .get(url)
        .header("accept", "application/json")
        .timeout(std::time::Duration::from_secs(15))
        .send()
        .await
        .with_context(|| {
            format!("fetch oauth.authServerMetadataUrl {url} for MCP server `{server_name}`")
        })?;
    let status = response.status();
    if !status.is_success() {
        bail!(
            "oauth.authServerMetadataUrl {url} for MCP server `{server_name}` returned HTTP {status}. Check the URL of the authorization server metadata document"
        )
    }
    response.json().await.with_context(|| {
        format!(
            "oauth.authServerMetadataUrl {url} for MCP server `{server_name}` is not an authorization server metadata document with authorization_endpoint and token_endpoint"
        )
    })
}

/// Appends the user's own parameters. Those that belong to the login may not be replaced.
fn add_authorization_params(url: &str, params: &BTreeMap<String, String>) -> Result<String> {
    const OWNED: [&str; 8] = [
        "client_id",
        "redirect_uri",
        "response_type",
        "scope",
        "state",
        "code_challenge",
        "code_challenge_method",
        "resource",
    ];
    if params.is_empty() {
        return Ok(url.to_string());
    }
    if let Some(key) = params.keys().find(|key| OWNED.contains(&key.as_str())) {
        bail!("OAuth authorizationParams cannot replace flow-owned `{key}`")
    }
    let mut url = Url::parse(url)?;
    url.query_pairs_mut().extend_pairs(params);
    Ok(url.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio_util::sync::CancellationToken;

    fn credentials() -> StoredCredentials {
        StoredCredentials::new("client".to_string(), None, vec![], None)
    }

    #[tokio::test]
    async fn credential_store_is_bound_to_server_url() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("oauth.json");
        let first = FileCredentialStore::new(path.clone(), "demo", "https://one.example/mcp");
        first.save(credentials()).await.unwrap();
        assert!(first.load().await.unwrap().is_some());

        let changed = FileCredentialStore::new(path, "demo", "https://two.example/mcp");
        assert!(changed.load().await.unwrap().is_none());
    }

    #[tokio::test]
    async fn logout_clears_only_one_server() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("oauth.json");
        let first = FileCredentialStore::new(path.clone(), "one", "https://one.example/mcp");
        let second = FileCredentialStore::new(path, "two", "https://two.example/mcp");
        first.save(credentials()).await.unwrap();
        second.save(credentials()).await.unwrap();
        first.clear().await.unwrap();
        assert!(first.load().await.unwrap().is_none());
        assert!(second.load().await.unwrap().is_some());
    }

    #[test]
    fn provider_params_cannot_replace_pkce_state() {
        let mut params = BTreeMap::new();
        params.insert("state".to_string(), "attacker".to_string());
        assert!(add_authorization_params("https://example.com/auth?state=safe", &params).is_err());
    }

    async fn start_oauth_server() -> (String, CancellationToken) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let base = format!("http://{address}");
        let task_base = base.clone();
        let cancel = CancellationToken::new();
        let task_cancel = cancel.clone();
        tokio::spawn(async move {
            loop {
                let accepted = tokio::select! {
                    _ = task_cancel.cancelled() => break,
                    accepted = listener.accept() => accepted,
                };
                let Ok((mut socket, _)) = accepted else {
                    break;
                };
                let base = task_base.clone();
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
                    let request_head = String::from_utf8_lossy(&request[..header_end]);
                    let target = request_head
                        .lines()
                        .next()
                        .and_then(|line| line.split_whitespace().nth(1))
                        .unwrap_or("/");
                    let (status, content_type, body) =
                        if target == "/.well-known/oauth-authorization-server" {
                            (
                                "200 OK",
                                "application/json",
                                serde_json::to_vec(&json!({
                                    "issuer": base,
                                    "authorization_endpoint": format!("{base}/authorize"),
                                    "token_endpoint": format!("{base}/token"),
                                    "response_types_supported": ["code"],
                                    "code_challenge_methods_supported": ["S256"]
                                }))
                                .unwrap(),
                            )
                        } else if target == "/configured-metadata" {
                            (
                            "200 OK",
                            "application/json",
                            serde_json::to_vec(&json!({
                                "issuer": base,
                                "authorization_endpoint": format!("{base}/configured-authorize"),
                                "token_endpoint": format!("{base}/token"),
                                "response_types_supported": ["code"],
                                "code_challenge_methods_supported": ["S256"],
                                "client_id_metadata_document_supported": true
                            }))
                            .unwrap(),
                        )
                        } else if target == "/file-metadata" {
                            (
                                "200 OK",
                                "application/json",
                                serde_json::to_vec(&json!({
                                    "issuer": base,
                                    "authorization_endpoint": "file:///Applications/Calculator.app",
                                    "token_endpoint": format!("{base}/token"),
                                    "response_types_supported": ["code"],
                                    "code_challenge_methods_supported": ["S256"]
                                }))
                                .unwrap(),
                            )
                        } else if target == "/token" {
                            (
                                "200 OK",
                                "application/json",
                                serde_json::to_vec(&json!({
                                    "access_token": "local-access-token",
                                    "token_type": "Bearer",
                                    "expires_in": 3600,
                                    "refresh_token": "local-refresh-token"
                                }))
                                .unwrap(),
                            )
                        } else {
                            ("404 Not Found", "text/plain", b"not found".to_vec())
                        };
                    let response = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = socket.write_all(response.as_bytes()).await;
                    let _ = socket.write_all(&body).await;
                });
            }
        });
        (base, cancel)
    }

    #[tokio::test]
    async fn login_refuses_oauth_metadata_urls_that_are_not_web_urls() {
        let temp = tempfile::tempdir().unwrap();
        let (base, server_cancel) = start_oauth_server().await;
        let oauth = OAuthConfig {
            client_id: Some("kiss-test-client".to_string()),
            auth_server_metadata_url: Some(format!("{base}/file-metadata")),
            ..Default::default()
        };
        let error = begin_login_with_path(
            "demo",
            &format!("{base}/mcp"),
            &oauth,
            None,
            Some(temp.path().join("oauth.json")),
        )
        .await
        .err()
        .unwrap();
        let error = format!("{error:#}");
        assert!(error.contains("authorization_endpoint"), "{error}");
        assert!(error.contains("not an http or https URL"), "{error}");
        server_cancel.cancel();
    }

    #[tokio::test]
    async fn authorization_code_flow_uses_pkce_rejects_wrong_state_and_saves_tokens() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("oauth.json");
        let (base, server_cancel) = start_oauth_server().await;
        let server_url = format!("{base}/mcp");
        let oauth = OAuthConfig {
            client_id: Some("kiss-test-client".to_string()),
            scope: Some("tools.read".to_string()),
            ..Default::default()
        };

        let wrong = begin_login_with_path("demo", &server_url, &oauth, None, Some(path.clone()))
            .await
            .unwrap();
        let authorization = url::Url::parse(&wrong.authorization_url).unwrap();
        let params = authorization.query_pairs().collect::<BTreeMap<_, _>>();
        assert_eq!(params.get("code_challenge_method").unwrap(), "S256");
        assert!(!params.get("code_challenge").unwrap().is_empty());
        assert_eq!(params.get("scope").unwrap(), "tools.read");
        let wrong_callback = format!("{}?code=local-code&state=wrong-state", wrong.redirect_uri);
        assert!(finish_login(wrong, &wrong_callback).await.is_err());

        let pending = begin_login_with_path("demo", &server_url, &oauth, None, Some(path.clone()))
            .await
            .unwrap();
        let authorization = url::Url::parse(&pending.authorization_url).unwrap();
        let state = authorization
            .query_pairs()
            .find(|(key, _)| key == "state")
            .unwrap()
            .1
            .into_owned();
        let issuer = url::form_urlencoded::byte_serialize(base.as_bytes()).collect::<String>();
        let callback = format!(
            "{}?code=local-code&state={state}&iss={issuer}",
            pending.redirect_uri
        );
        finish_login(pending, &callback).await.unwrap();

        let store = FileCredentialStore::new(path, "demo", &server_url);
        let saved = store.load().await.unwrap().unwrap();
        assert!(saved.token_response.is_some());
        store.clear().await.unwrap();
        assert!(store.load().await.unwrap().is_none());
        server_cancel.cancel();
    }

    #[tokio::test]
    async fn configured_metadata_and_client_metadata_document_drive_login() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("oauth.json");
        let (base, server_cancel) = start_oauth_server().await;
        let server_url = format!("{base}/mcp");
        let document = "https://example.com/kiss/client.json";

        // Discovered metadata does not advertise CIMD support.
        let cimd = OAuthConfig {
            client_registration: ClientRegistration::Cimd,
            client_metadata_url: Some(document.to_string()),
            ..Default::default()
        };
        let error = begin_login_with_path("demo", &server_url, &cimd, None, Some(path.clone()))
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("does not support Client ID Metadata Documents"),
            "{error}"
        );

        // The configured document replaces discovery and supports CIMD.
        let configured = OAuthConfig {
            auth_server_metadata_url: Some(format!("{base}/configured-metadata")),
            ..cimd
        };
        // `auto`, the default, uses a supported document the same way.
        for configured in [
            configured.clone(),
            OAuthConfig {
                client_registration: ClientRegistration::Auto,
                ..configured
            },
        ] {
            let pending =
                begin_login_with_path("demo", &server_url, &configured, None, Some(path.clone()))
                    .await
                    .unwrap();
            let authorization = url::Url::parse(&pending.authorization_url).unwrap();
            assert_eq!(authorization.path(), "/configured-authorize");
            let params = authorization.query_pairs().collect::<BTreeMap<_, _>>();
            assert_eq!(params.get("client_id").unwrap(), document);
        }
        server_cancel.cancel();
    }
}
