//! Tokens: how kiss asks for them, and how a connection uses and refreshes a saved login.

use super::discovery::{Discovery, Metadata};
use super::exchange::{self, Reply};
use super::store::{FileCredentialStore, StoredCredentials, TokenResponse};
use crate::config::{OAuthConfig, is_document_url};
use crate::error::AuthError;
use anyhow::Result;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use kiss_net::{HeaderMap, HeaderValue, Method, StatusCode, header};
use serde::Deserialize;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};
use thiserror::Error;
use url::{Url, form_urlencoded};

/// A token is refreshed this many seconds before it ends.
const REFRESH_AHEAD: u64 = 30;

/// The sign-in of one server.
pub(crate) struct SignIn {
    pub(super) base: Url,
    pub(super) store: FileCredentialStore,
    pub(super) metadata: Metadata,
    pub(super) client: ClientIdentity,
    /// What the token is for. It goes into every token request.
    pub(super) resource: String,
}

/// Who kiss is for the authorization server.
pub(super) struct ClientIdentity {
    pub id: String,
    pub secret: Option<String>,
    /// The secret goes into the body, not into a header.
    pub secret_in_body: bool,
}

#[derive(Debug, Error)]
pub(super) enum TokenError {
    /// The server refused the login itself.
    #[error("{0}")]
    Rejected(String),
    /// The reply was not a token.
    #[error("Failed to parse server response")]
    Unreadable(Vec<u8>),
    #[error("{0}")]
    Other(String),
}

impl TokenError {
    /// The token in the body of a reply that had a wrong status, or a better text for the error.
    pub fn second_look(self) -> Result<TokenResponse, Self> {
        match self {
            Self::Unreadable(body) => {
                serde_json::from_slice(&body).map_err(|error| Self::Other(error.to_string()))
            }
            error => Err(error),
        }
    }
}

impl TokenResponse {
    pub(super) fn scopes(&self) -> Option<Vec<String>> {
        let scope = self.scope.as_deref()?;
        Some(scope.split(' ').map(str::to_string).collect())
    }
}

impl SignIn {
    /// Prepares the saved login of a server for a connection, or answers `None` when the user must
    /// sign in first.
    pub async fn restore(
        server_name: &str,
        server_url: &str,
        oauth: &OAuthConfig,
        credential_path: Option<PathBuf>,
    ) -> Result<Option<Self>> {
        let base = super::parse_server_url(server_url)?;
        let store = FileCredentialStore::open(credential_path, server_name, server_url)?;
        let configured = match &oauth.auth_server_metadata_url {
            Some(url) => Some(super::fetch_metadata(server_name, url).await?),
            None => None,
        };
        let Some(saved) = store.load().await? else {
            return Ok(None);
        };
        if saved.token_response.is_none() {
            return Ok(None);
        }
        let mut discovery = Discovery::new(&base, oauth.skip_issuer_metadata_validation);
        let metadata = match configured {
            Some(metadata) => metadata,
            None => discovery.run(None).await?,
        };
        if let (Some(old), Some(new)) = (&saved.issuer, &metadata.issuer)
            && old != new
        {
            // Tokens of another authorization server must not be sent. A client id that is a
            // document is valid everywhere.
            if is_document_url(&saved.client_id) {
                store
                    .save(StoredCredentials {
                        issuer: Some(new.clone()),
                        ..StoredCredentials::new(saved.client_id, None, Vec::new(), None)
                    })
                    .await?;
            } else {
                store.clear().await?;
            }
            return Ok(None);
        }
        metadata.check_endpoints()?;
        Ok(Some(Self {
            resource: discovery.resource.unwrap_or_else(|| base.to_string()),
            base,
            store,
            metadata,
            client: ClientIdentity {
                id: saved.client_id,
                secret: None,
                secret_in_body: false,
            },
        }))
    }

    /// The token for the next request, refreshed when it is about to end. `None` means that only a
    /// new login helps.
    pub async fn token(&self) -> Result<Option<String>, AuthError> {
        let Some(saved) = self.store.load().await? else {
            return Ok(None);
        };
        let Some(token) = saved.token_response else {
            return Ok(None);
        };
        if let (Some(life), Some(since)) = (token.expires_in, saved.token_received_at) {
            let left = life.saturating_sub(now().saturating_sub(since));
            if left < REFRESH_AHEAD.min(life / 2).max(1) {
                return self.refresh().await;
            }
        }
        Ok(Some(token.access_token))
    }

    /// Trades the refresh token for a new token, and saves it.
    pub async fn refresh(&self) -> Result<Option<String>, AuthError> {
        let Some(saved) = self.store.load().await? else {
            return Ok(None);
        };
        let old = saved.token_response.and_then(|token| token.refresh_token);
        let Some(old) = old.filter(|_| saved.client_id == self.client.id) else {
            return Ok(None);
        };
        let form = [("grant_type", "refresh_token"), ("refresh_token", &old)];
        let mut token = match self.request_token(&form, None).await {
            Ok(token) => token,
            Err(TokenError::Rejected(_)) => return Ok(None),
            Err(error) => {
                return Err(AuthError(format!("OAuth token refresh failed: {error}")));
            }
        };
        // Without a new refresh token the old one stays good.
        token.refresh_token.get_or_insert(old);
        let scopes = if saved.granted_scopes.is_empty() {
            token.scopes().unwrap_or_default()
        } else {
            saved.granted_scopes
        };
        let access = token.access_token.clone();
        self.save(token, scopes).await?;
        Ok(Some(access))
    }

    pub(super) async fn save(&self, token: TokenResponse, scopes: Vec<String>) -> Result<()> {
        self.store
            .save(StoredCredentials {
                issuer: self.metadata.issuer.clone(),
                ..StoredCredentials::new(self.client.id.clone(), Some(token), scopes, Some(now()))
            })
            .await
    }

    /// Asks the token endpoint. `form` says what for.
    pub(super) async fn request_token(
        &self,
        form: &[(&str, &str)],
        redirect_uri: Option<&str>,
    ) -> Result<TokenResponse, TokenError> {
        let not_sent = || TokenError::Other("Request failed".to_string());
        let url = Url::parse(&self.metadata.token_endpoint).map_err(|_| not_sent())?;
        let (headers, body) = self.token_request(form, redirect_uri);
        let reply = exchange::send(&self.base, Method::POST, &url, headers, Some(body))
            .await
            .map_err(|_| not_sent())?;
        read_token(reply)
    }

    fn token_request(
        &self,
        form: &[(&str, &str)],
        redirect_uri: Option<&str>,
    ) -> (HeaderMap, String) {
        let ClientIdentity {
            id,
            secret,
            secret_in_body,
        } = &self.client;
        let mut headers = HeaderMap::from_iter([
            (header::ACCEPT, HeaderValue::from_static("application/json")),
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/x-www-form-urlencoded"),
            ),
        ]);
        let mut body = form_urlencoded::Serializer::new(String::new());
        body.extend_pairs(form);
        match secret {
            Some(secret) if !secret_in_body => {
                let encode = |text: &str| {
                    form_urlencoded::byte_serialize(text.as_bytes()).collect::<String>()
                };
                let login = BASE64.encode(format!("{}:{}", encode(id), encode(secret)));
                headers.insert(
                    header::AUTHORIZATION,
                    HeaderValue::try_from(format!("Basic {login}"))
                        .expect("base64 is a header value"),
                );
            }
            _ => {
                body.append_pair("client_id", id);
                body.extend_pairs(secret.as_ref().map(|secret| ("client_secret", secret)));
            }
        }
        body.extend_pairs(redirect_uri.map(|uri| ("redirect_uri", uri)));
        body.append_pair("resource", &self.resource);
        (headers, body.finish())
    }
}

/// Reads the reply of a token endpoint (RFC 6749).
fn read_token(reply: Reply) -> Result<TokenResponse, TokenError> {
    #[derive(Deserialize)]
    struct Refusal {
        error: String,
        error_description: Option<String>,
        error_uri: Option<String>,
    }

    let Reply {
        status,
        headers,
        body,
    } = reply;
    let empty =
        |what: &str| TokenError::Other(format!("Other error: server returned empty {what}"));
    if status != StatusCode::OK {
        if body.is_empty() {
            return Err(empty("error response"));
        }
        let Ok(refusal) = serde_json::from_slice::<Refusal>(&body) else {
            return Err(TokenError::Unreadable(body));
        };
        let mut text = format!("Server returned error response: {}", refusal.error);
        if let Some(description) = refusal.error_description {
            text.push_str(&format!(": {description}"));
        }
        if let Some(uri) = refusal.error_uri {
            text.push_str(&format!(" (see {uri})"));
        }
        return Err(if refusal.error == "invalid_grant" {
            TokenError::Rejected(text)
        } else {
            TokenError::Other(text)
        });
    }
    if let Some(kind) = headers.get(header::CONTENT_TYPE)
        && !kind
            .to_str()
            .is_ok_and(|kind| kind.to_ascii_lowercase().starts_with("application/json"))
    {
        return Err(TokenError::Other(format!(
            "Other error: unexpected response Content-Type: {kind:?}, should be `application/json`"
        )));
    }
    if body.is_empty() {
        return Err(empty("response body"));
    }
    serde_json::from_slice(&body).map_err(|_| TokenError::Unreadable(body))
}

impl From<anyhow::Error> for AuthError {
    fn from(error: anyhow::Error) -> Self {
        Self(format!("{error:#}"))
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_secs())
}
