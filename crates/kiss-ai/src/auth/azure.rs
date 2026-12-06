//! Microsoft Entra ID credentials for Azure OpenAI.

use crate::ResolvedCredential;
use anyhow::Result;
use azure_core::credentials::{AccessToken, TokenCredential};
use azure_core::http::{ClientMethodOptions, ClientOptions, Transport};
use azure_core::time::{self, OffsetDateTime};
use azure_identity::{
    AzureCliCredential, ClientAssertion, ClientAssertionCredential,
    ClientAssertionCredentialOptions, ClientSecretCredential, ClientSecretCredentialOptions,
    ManagedIdentityCredential, ManagedIdentityCredentialOptions, WorkloadIdentityCredential,
    WorkloadIdentityCredentialOptions,
};
use std::sync::Arc;

const SCOPE: &str = "https://ai.azure.com/.default";
pub(super) const ENTRA_MARKER: &str = "azure-entra-id";
pub(super) const PROVIDER: &str = "azure";

pub(super) fn env_var_names() -> &'static [&'static str] {
    &["AZURE_OPENAI_API_KEY", "AZURE_OPENAI_AUTH_TOKEN"]
}

pub(super) fn is_entra_marker(entry: &super::AuthEntry) -> bool {
    matches!(entry, super::AuthEntry::Detailed { key, .. } if key == ENTRA_MARKER)
}

pub(super) fn resolve_local(
    declared: &std::collections::BTreeMap<String, String>,
) -> Option<ResolvedCredential> {
    if let Some(entry) = super::read_auth_file().entries.get(PROVIDER) {
        return resolve_entry_local(entry);
    }
    for variable in env_var_names() {
        if let Ok(value) = std::env::var(variable)
            && !value.is_empty()
        {
            return Some(if *variable == "AZURE_OPENAI_AUTH_TOKEN" {
                ResolvedCredential::bearer(value)
            } else {
                ResolvedCredential::api_key(value)
            });
        }
    }
    let value = declared.get(PROVIDER)?;
    if let Some(variable) = value.strip_prefix('$') {
        let value = std::env::var(variable)
            .ok()
            .filter(|value| !value.is_empty())?;
        Some(if variable == "AZURE_OPENAI_AUTH_TOKEN" {
            ResolvedCredential::bearer(value)
        } else {
            ResolvedCredential::api_key(value)
        })
    } else {
        Some(ResolvedCredential::api_key(value))
    }
}

fn resolve_entry_local(entry: &super::AuthEntry) -> Option<ResolvedCredential> {
    if is_entra_marker(entry) {
        return None;
    }
    Some(match entry {
        super::AuthEntry::Key(key) | super::AuthEntry::Detailed { key, .. } => {
            ResolvedCredential::api_key(key)
        }
        super::AuthEntry::OAuth(credential) => ResolvedCredential::bearer(&credential.access),
    })
}

pub(super) async fn resolve_entry(entry: &super::AuthEntry) -> Result<ResolvedCredential> {
    if is_entra_marker(entry) {
        return Ok(ResolvedCredential::bearer(access_token().await?));
    }
    Ok(resolve_entry_local(entry).expect("non-Entra Azure entry has a local credential"))
}

pub(super) async fn resolve_async(
    declared: &std::collections::BTreeMap<String, String>,
) -> Result<Option<ResolvedCredential>> {
    if let Some(entry) = super::read_auth_file().entries.get(PROVIDER) {
        return Ok(Some(resolve_entry(entry).await?));
    }
    Ok(resolve_local(declared))
}

/// Get a Microsoft Entra token. The sources are tried in the order of the
/// earlier `DefaultAzureCredential`: environment (workload identity or client
/// secret), managed identity, then the Azure CLI. The Azure CLI does not cache
/// its tokens, so the last token is kept here until 5 minutes before expiry.
async fn access_token() -> Result<String> {
    static TOKEN: tokio::sync::Mutex<Option<AccessToken>> = tokio::sync::Mutex::const_new(None);
    let mut cached = TOKEN.lock().await;
    if let Some(token) = cached.as_ref()
        && token.expires_on > OffsetDateTime::now_utc() + time::Duration::minutes(5)
    {
        return Ok(token.token.secret().to_string());
    }
    let token = request_token().await?;
    if token.token.secret().is_empty() {
        anyhow::bail!(
            "Microsoft Entra returned an empty Azure OpenAI token. Sign in again with `az login`, or check the credential in AZURE_CLIENT_ID and AZURE_TENANT_ID"
        );
    }
    let secret = token.token.secret().to_string();
    *cached = Some(token);
    Ok(secret)
}

async fn request_token() -> Result<AccessToken> {
    // Azure requests use the KISS client, which trusts only the operating
    // system's root certificates, as all other provider requests do.
    let client_options = || ClientOptions {
        transport: Some(Transport::new(Arc::new(
            crate::stream::http_client().clone(),
        ))),
        ..ClientOptions::default()
    };
    let mut failures = Vec::new();

    // The environment sources in the order of the earlier
    // `EnvironmentCredential`: it used the first one that it could build.
    let tenant_id = std::env::var("AZURE_TENANT_ID").unwrap_or_default();
    let client_id = std::env::var("AZURE_CLIENT_ID").unwrap_or_default();
    let mut environment: Vec<(&str, azure_core::Result<Arc<dyn TokenCredential>>)> = Vec::new();
    if let Ok(token) = std::env::var("AZURE_FEDERATED_TOKEN") {
        environment.push((
            "workload identity",
            ClientAssertionCredential::new(
                tenant_id.clone(),
                client_id.clone(),
                FederatedToken(token),
                Some(ClientAssertionCredentialOptions {
                    client_options: client_options(),
                }),
            )
            .map(|credential| credential as Arc<dyn TokenCredential>),
        ));
    } else if std::env::var_os("AZURE_FEDERATED_TOKEN_FILE").is_some() {
        environment.push((
            "workload identity",
            WorkloadIdentityCredential::new(Some(WorkloadIdentityCredentialOptions {
                credential_options: ClientAssertionCredentialOptions {
                    client_options: client_options(),
                },
                ..WorkloadIdentityCredentialOptions::default()
            }))
            .map(|credential| credential as Arc<dyn TokenCredential>),
        ));
    }
    if let Ok(secret) = std::env::var("AZURE_CLIENT_SECRET") {
        environment.push((
            "client secret",
            ClientSecretCredential::new(
                &tenant_id,
                client_id,
                secret.into(),
                Some(ClientSecretCredentialOptions {
                    client_options: client_options(),
                }),
            )
            .map(|credential| credential as Arc<dyn TokenCredential>),
        ));
    }
    if environment.is_empty() {
        failures.push(
            "environment: none of AZURE_FEDERATED_TOKEN, AZURE_FEDERATED_TOKEN_FILE, and AZURE_CLIENT_SECRET is set"
                .to_string(),
        );
    }
    for (name, credential) in environment {
        match credential {
            Ok(credential) => {
                match credential.get_token(&[SCOPE], None).await {
                    Ok(token) => return Ok(token),
                    Err(error) => failures.push(format!("{name}: {error}")),
                }
                break;
            }
            Err(error) => failures.push(format!("{name}: {error}")),
        }
    }

    // On a computer that is not an Azure host, the instance metadata service
    // does not answer. Give it 1 second, as `DefaultAzureCredential` did.
    let metadata_service = std::env::var_os("IDENTITY_ENDPOINT").is_none()
        && std::env::var_os("MSI_ENDPOINT").is_none();
    let limit = std::time::Duration::from_secs(if metadata_service { 1 } else { 30 });
    match ManagedIdentityCredential::new(Some(ManagedIdentityCredentialOptions {
        client_options: client_options(),
        ..ManagedIdentityCredentialOptions::default()
    })) {
        Ok(credential) => {
            match tokio::time::timeout(limit, credential.get_token(&[SCOPE], None)).await {
                Ok(Ok(token)) => return Ok(token),
                Ok(Err(error)) => failures.push(format!("managed identity: {error}")),
                Err(_) => failures.push(format!(
                    "managed identity: no answer in {} s",
                    limit.as_secs()
                )),
            }
        }
        Err(error) => failures.push(format!("managed identity: {error}")),
    }

    match AzureCliCredential::new(None) {
        Ok(credential) => match credential.get_token(&[SCOPE], None).await {
            Ok(token) => return Ok(token),
            Err(error) => failures.push(format!("Azure CLI: {error}")),
        },
        Err(error) => failures.push(format!("Azure CLI: {error}")),
    }

    anyhow::bail!(
        "KISS could not get a Microsoft Entra token for Azure OpenAI ({}). Run `az login`, set AZURE_TENANT_ID, AZURE_CLIENT_ID, and AZURE_CLIENT_SECRET (or AZURE_FEDERATED_TOKEN_FILE), or run KISS on an Azure host with a managed identity",
        failures.join("; ")
    )
}

/// A federated token given inline in `AZURE_FEDERATED_TOKEN`. The earlier
/// Azure crate read it next to `AZURE_FEDERATED_TOKEN_FILE`; version 1.0 reads
/// only the file.
struct FederatedToken(String);

impl std::fmt::Debug for FederatedToken {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("FederatedToken(..)")
    }
}

#[async_trait::async_trait]
impl ClientAssertion for FederatedToken {
    async fn secret(&self, _: Option<ClientMethodOptions<'_>>) -> azure_core::Result<String> {
        Ok(self.0.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_azure_entries_keep_their_credential_kind() {
        assert_eq!(
            resolve_entry_local(&super::super::AuthEntry::Key("key".into())),
            Some(ResolvedCredential::api_key("key"))
        );
        assert_eq!(
            resolve_entry_local(&super::super::AuthEntry::Detailed {
                key: ENTRA_MARKER.into(),
                env: Default::default(),
            }),
            None
        );
    }
}
