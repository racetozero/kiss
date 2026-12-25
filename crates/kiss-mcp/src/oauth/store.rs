//! Saved sign-ins (`~/.kiss/agent/mcp-oauth.json`). An entry belongs to the URL that it was made for:
//! credentials saved for another URL are removed, and never sent.

use anyhow::{Context as _, Result, anyhow};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct CredentialFile {
    servers: BTreeMap<String, CredentialEnvelope>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CredentialEnvelope {
    server_url: String,
    credentials: StoredCredentials,
}

/// What the authorization server of one tool server gave us.
#[derive(Clone, Serialize, Deserialize)]
pub struct StoredCredentials {
    pub client_id: String,
    pub token_response: Option<TokenResponse>,
    #[serde(default)]
    pub granted_scopes: Vec<String>,
    /// Unix seconds.
    pub token_received_at: Option<u64>,
    pub issuer: Option<String>,
}

impl StoredCredentials {
    pub fn new(
        client_id: String,
        token_response: Option<TokenResponse>,
        granted_scopes: Vec<String>,
        token_received_at: Option<u64>,
    ) -> Self {
        Self {
            client_id,
            token_response,
            granted_scopes,
            token_received_at,
            issuer: None,
        }
    }
}

/// The answer of a token endpoint.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename = "StandardTokenResponse")] // the name in the error for a damaged file
pub struct TokenResponse {
    pub access_token: String,
    #[serde(deserialize_with = "lower_case")]
    pub token_type: String,
    /// Seconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_in: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    /// What else the server sent.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

fn lower_case<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    String::deserialize(deserializer).map(|text| text.to_lowercase())
}

#[derive(Debug, Clone)]
pub struct FileCredentialStore {
    path: PathBuf,
    server_name: String,
    server_url: String,
}

impl FileCredentialStore {
    pub fn discover(server_name: &str, server_url: &str) -> Result<Self> {
        let path = kiss_ai::paths::agent_dir()
            .context("no home directory")?
            .join("mcp-oauth.json");
        Ok(Self::new(path, server_name, server_url))
    }

    /// The store in the file `path`, or in that of the agent directory.
    pub(super) fn open(path: Option<PathBuf>, server_name: &str, server_url: &str) -> Result<Self> {
        match path {
            Some(path) => Ok(Self::new(path, server_name, server_url)),
            None => Self::discover(server_name, server_url),
        }
    }

    pub fn new(
        path: PathBuf,
        server_name: impl Into<String>,
        server_url: impl Into<String>,
    ) -> Self {
        Self {
            path,
            server_name: server_name.into(),
            server_url: server_url.into(),
        }
    }

    pub async fn load(&self) -> Result<Option<StoredCredentials>> {
        self.update(|file| match file.servers.get(&self.server_name) {
            None => (None, false),
            Some(envelope) if envelope.server_url == self.server_url => {
                (Some(envelope.credentials.clone()), false)
            }
            // Credentials saved for another URL must not be sent to this one.
            Some(_) => {
                file.servers.remove(&self.server_name);
                (None, true)
            }
        })
    }

    pub async fn save(&self, credentials: StoredCredentials) -> Result<()> {
        self.update(|file| {
            file.servers.insert(
                self.server_name.clone(),
                CredentialEnvelope {
                    server_url: self.server_url.clone(),
                    credentials,
                },
            );
            ((), true)
        })
    }

    pub async fn clear(&self) -> Result<()> {
        self.update(|file| ((), file.servers.remove(&self.server_name).is_some()))
    }

    /// Read, change and write the file under its lock, so a save for one
    /// server cannot drop the credentials another server saved meanwhile.
    /// `change` returns its result and whether it changed the file.
    fn update<T>(&self, change: impl FnOnce(&mut CredentialFile) -> (T, bool)) -> Result<T> {
        kiss_ai::config_file::with_lock(&self.path, || {
            let mut file: CredentialFile = kiss_ai::config_file::read_json(&self.path)?;
            let (result, changed) = change(&mut file);
            if changed {
                kiss_ai::config_file::write_private_json(&self.path, &file)?;
            }
            Ok(result)
        })
        .map_err(|error| anyhow!("Internal error: {error:#}"))
    }
}

pub async fn has_credentials(server_name: &str, server_url: &str) -> Result<bool> {
    Ok(FileCredentialStore::discover(server_name, server_url)?
        .load()
        .await?
        .is_some())
}

pub async fn logout(server_name: &str, server_url: &str) -> Result<bool> {
    let store = FileCredentialStore::discover(server_name, server_url)?;
    let existed = store.load().await?.is_some();
    store.clear().await?;
    Ok(existed)
}
