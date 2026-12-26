//! Microsoft Entra ID tokens for Azure OpenAI, without the Azure SDK.
//!
//! The sources go in the order of Azure's `DefaultAzureCredential`: the environment (a workload
//! identity or a client secret), a managed identity, and the Azure CLI. The error texts are those
//! of the Azure SDK for Rust, which kiss used before.

use crate::environment::Environment;
use kiss_net::{Client, HeaderMap, RequestBuilder, StatusCode, Url};
use serde::{Deserialize, Deserializer, de::Error as _};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

const RESOURCE: &str = "https://ai.azure.com";
const SCOPE: &str = "https://ai.azure.com/.default";

struct Token {
    secret: String,
    /// The end in Unix seconds.
    ends: i64,
}

/// Get a Microsoft Entra token. The Azure CLI does not cache its tokens, so the last token is kept
/// here until 5 minutes before expiry.
pub(super) async fn access_token() -> anyhow::Result<String> {
    static TOKEN: tokio::sync::Mutex<Option<Token>> = tokio::sync::Mutex::const_new(None);
    let mut kept = TOKEN.lock().await;
    if let Some(token) = kept.as_ref()
        && token.ends > now() + 5 * 60
    {
        return Ok(token.secret.clone());
    }
    let token = request_token(&Environment::read()).await?;
    if token.secret.is_empty() {
        anyhow::bail!(
            "Microsoft Entra returned an empty Azure OpenAI token. Sign in again with `az login`, or check the credential in AZURE_CLIENT_ID and AZURE_TENANT_ID"
        );
    }
    let secret = token.secret.clone();
    *kept = Some(token);
    Ok(secret)
}

fn now() -> i64 {
    jiff::Timestamp::now().as_second()
}

async fn request_token(env: &Environment) -> anyhow::Result<Token> {
    let mut failures = Vec::new();
    if let Some(token) = token_from_environment(env, &mut failures).await {
        return Ok(token);
    }
    // On a computer that is not an Azure host, the instance metadata service
    // does not answer. Give it 1 second, as `DefaultAzureCredential` did.
    let is_host = env.var("IDENTITY_ENDPOINT").is_some() || env.var("MSI_ENDPOINT").is_some();
    let limit = Duration::from_secs(if is_host { 30 } else { 1 });
    match tokio::time::timeout(limit, token_from_host(env)).await {
        Ok(Ok(token)) => return Ok(token),
        Ok(Err(error)) => failures.push(format!("managed identity: {error}")),
        Err(_) => failures.push(format!(
            "managed identity: no answer in {} s",
            limit.as_secs()
        )),
    }
    match token_from_cli().await {
        Ok(token) => return Ok(token),
        Err(error) => failures.push(format!(
            "Azure CLI: {}",
            credential_error("AzureCliCredential", &error)
        )),
    }
    anyhow::bail!(
        "KISS could not get a Microsoft Entra token for Azure OpenAI ({}). Run `az login`, set AZURE_TENANT_ID, AZURE_CLIENT_ID, and AZURE_CLIENT_SECRET (or AZURE_FEDERATED_TOKEN_FILE), or run KISS on an Azure host with a managed identity",
        failures.join("; ")
    )
}

/// The error of a credential of the SDK, with the link to its guide.
fn credential_error(credential: &str, why: &str) -> String {
    let guide = match credential {
        "AzureCliCredential" => "#azure-cli",
        "ClientSecretCredential" => "#client-secret",
        "ManagedIdentityCredential" => "#managed-id",
        "WorkloadIdentityCredential" => "#workload",
        _ => "",
    };
    let why = why.trim_matches(['\t', '\x0c', ' ']);
    let gap = if why.starts_with('\n') { "" } else { " " };
    let link = if guide.is_empty() {
        ""
    } else {
        "\nTo troubleshoot, visit https://aka.ms/azsdk/rust/identity/troubleshoot"
    };
    format!("{credential} authentication failed.{gap}{why}{link}{guide}")
}

/// When the SDK sends a request again.
struct Retry {
    first_wait: Duration,
    count: u32,
    /// No attempt starts after this time.
    limit: Duration,
    statuses: &'static [u16],
}

const RETRY: Retry = Retry {
    first_wait: Duration::from_millis(200),
    count: 8,
    limit: Duration::from_secs(60),
    statuses: &[408, 429, 500, 502, 503, 504],
};

/// The metadata service can take its time after the start of a machine.
const METADATA_RETRY: Retry = Retry {
    first_wait: Duration::from_millis(1340),
    count: 6,
    limit: Duration::from_secs(72),
    statuses: &[
        404, 410, 429, 500, 501, 502, 503, 504, 505, 506, 507, 508, 510, 511,
    ],
};

impl Retry {
    async fn send(&self, request: RequestBuilder) -> Result<(StatusCode, String), String> {
        const LONGEST_WAIT: Duration = Duration::from_secs(30);
        let mut tries = 0;
        let mut started = None;
        loop {
            let request = request.try_clone().ok_or("the request is not valid")?;
            let reply = async {
                let response = request.send().await?;
                let (status, headers) = (response.status(), response.headers().clone());
                Ok::<_, kiss_net::Error>((status, headers, response.text().await?))
            };
            let reply = reply.await;
            let mut asked = Duration::ZERO;
            if let Ok((status, headers, body)) = &reply {
                if !self.statuses.contains(&status.as_u16()) {
                    return Ok((*status, body.clone()));
                }
                if matches!(status.as_u16(), 429 | 503) {
                    asked = retry_after(headers).unwrap_or_default();
                }
            }
            if tries == self.count
                || started.get_or_insert_with(Instant::now).elapsed() >= self.limit
            {
                return match reply {
                    Ok((status, _, body)) => Ok((status, body)),
                    Err(_) => {
                        Err("retry policy expired and the request will no longer be retried".into())
                    }
                };
            }
            tries += 1;
            let chance = Duration::from_millis(rand::random::<u8>().into());
            let wait = (self.first_wait * 2_u32.pow(tries) + chance).min(LONGEST_WAIT);
            tokio::time::sleep(wait.max(asked)).await;
        }
    }
}

/// How long the server asks to wait.
fn retry_after(headers: &HeaderMap) -> Option<Duration> {
    let header = |name| headers.get(name)?.to_str().ok();
    let milliseconds = ["x-ms-retry-after-ms", "retry-after-ms"]
        .into_iter()
        .find_map(|name| header(name)?.parse().ok());
    if let Some(milliseconds) = milliseconds {
        return Some(Duration::from_millis(milliseconds));
    }
    let after = header("retry-after")?;
    if let Ok(seconds) = after.parse() {
        return Some(Duration::from_secs(seconds));
    }
    let date = jiff::fmt::rfc2822::parse(after).ok()?;
    let seconds = date.timestamp().as_second() - now();
    Some(Duration::from_secs(seconds.try_into().unwrap_or_default()))
}

/// The SDK follows no redirect.
fn client() -> &'static Client {
    static CLIENT: LazyLock<Client> = LazyLock::new(|| {
        kiss_net::client()
            .connect_timeout(Duration::from_secs(20))
            .timeout(Duration::from_secs(60))
            .redirect(kiss_net::redirect::Policy::none())
            .build()
            .expect("the settings of the client are valid")
    });
    &CLIENT
}

/// The token of the first source in the environment that is set up right. A source with a wrong
/// setup adds to `failures`, and so does the first one that gets no token.
async fn token_from_environment(env: &Environment, failures: &mut Vec<String>) -> Option<Token> {
    let is_workload = env.var("AZURE_FEDERATED_TOKEN").is_some()
        || env.var("AZURE_FEDERATED_TOKEN_FILE").is_some();
    let secret = env.var("AZURE_CLIENT_SECRET");
    if !is_workload && secret.is_none() {
        failures.push("environment: none of AZURE_FEDERATED_TOKEN, AZURE_FEDERATED_TOKEN_FILE, and AZURE_CLIENT_SECRET is set".into());
    }
    let workload = is_workload.then(|| ("workload identity", Application::with_assertion(env)));
    let secret = secret.map(|secret| ("client secret", Application::with_secret(env, secret)));
    for (name, application) in [workload, secret].into_iter().flatten() {
        match application {
            Err(error) => failures.push(format!("{name}: {error}")),
            Ok(application) => match application.token().await {
                Ok(token) => return Some(token),
                Err(error) => {
                    let error = credential_error(application.credential, &error);
                    failures.push(format!("{name}: {error}"));
                    return None;
                }
            },
        }
    }
    None
}

/// An application that proves who it is.
struct Application {
    /// The name of the SDK for this way, which stands in its errors.
    credential: &'static str,
    endpoint: Url,
    form: Vec<(&'static str, String)>,
}

impl Application {
    fn with_secret(env: &Environment, secret: &str) -> Result<Self, String> {
        let form = vec![("client_secret", secret.to_owned())];
        Self::new(env, "ClientSecretCredential", form)
    }

    fn with_assertion(env: &Environment) -> Result<Self, String> {
        let form = |token: String| {
            vec![
                ("client_assertion", token),
                (
                    "client_assertion_type",
                    "urn:ietf:params:oauth:client-assertion-type:jwt-bearer".to_owned(),
                ),
            ]
        };
        if let Some(token) = env.var("AZURE_FEDERATED_TOKEN") {
            return Self::new(env, "ClientAssertionCredential", form(token.to_owned()));
        }
        let Some(tenant) = env.var("AZURE_TENANT_ID") else {
            return Err(
                "no tenant ID specified. Check pod configuration or set tenant_id in the options"
                    .into(),
            );
        };
        check_tenant(tenant)?;
        if env.var("AZURE_CLIENT_ID").is_none() {
            return Err(
                "no client id specified. Check pod configuration or set client_id in the options"
                    .into(),
            );
        }
        let path = env.var("AZURE_FEDERATED_TOKEN_FILE").unwrap_or_default();
        let token = std::fs::read_to_string(path)
            .map_err(|_| format!("failed to read federated token from file {path}"))?;
        Self::new(env, "WorkloadIdentityCredential", form(token))
    }

    /// `form` holds the proof.
    fn new(
        env: &Environment,
        credential: &'static str,
        mut form: Vec<(&'static str, String)>,
    ) -> Result<Self, String> {
        let tenant = env.var("AZURE_TENANT_ID").unwrap_or_default();
        check_tenant(tenant)?;
        let client = env.var("AZURE_CLIENT_ID").unwrap_or_default();
        if client.is_empty() {
            return Err("no client ID specified".into());
        }
        if form.contains(&("client_secret", String::new())) {
            return Err("no secret specified".into());
        }
        form.push(("client_id", client.to_owned()));
        form.push(("grant_type", "client_credentials".to_owned()));
        form.push(("scope", SCOPE.to_owned()));
        // The SDK sends them in this order.
        form.sort_unstable();
        let host = env
            .var("AZURE_AUTHORITY_HOST")
            .unwrap_or("https://login.microsoftonline.com");
        let url = Url::parse(host).map_err(|error| error.to_string())?;
        if url.scheme() != "https" {
            return Err(format!("authority host doesn't use HTTPS scheme: {host}"));
        }
        Ok(Self {
            credential,
            endpoint: url
                .join(&format!("/{tenant}/oauth2/v2.0/token"))
                .map_err(|_| format!("tenant_id {tenant} could not be URL encoded"))?,
            form,
        })
    }

    async fn token(&self) -> Result<Token, String> {
        #[derive(Default, Deserialize)]
        #[serde(default)]
        struct Granted {
            access_token: String,
            expires_in: i64,
        }
        #[derive(Default, Deserialize)]
        #[serde(default)]
        struct Refused<'a> {
            error_description: &'a str,
        }
        let request = client().post(self.endpoint.clone()).form(&self.form);
        let (status, body) = RETRY.send(request).await?;
        if !status.is_success() {
            let refused: Refused = parse(&body)?;
            return Err(refused.error_description.to_owned());
        }
        let granted: Granted = parse(&body)?;
        Ok(Token {
            secret: granted.access_token,
            ends: now().saturating_add(granted.expires_in),
        })
    }
}

fn check_tenant(tenant: &str) -> Result<(), String> {
    let is_known = |character: char| character.is_alphanumeric() || matches!(character, '.' | '-');
    if tenant.is_empty() || !tenant.chars().all(is_known) {
        return Err(format!(
            "invalid tenant ID {tenant}. You can locate your tenantID by following the instructions listed here: https://learn.microsoft.com/partner-center/find-ids-and-domain-names"
        ));
    }
    Ok(())
}

fn parse<'a, T: Deserialize<'a>>(text: &'a str) -> Result<T, String> {
    serde_json::from_str(text).map_err(|error| error.to_string())
}

/// The token of the identity that Azure gives this host.
async fn token_from_host(env: &Environment) -> Result<Token, String> {
    #[derive(Deserialize)]
    struct Granted {
        access_token: String,
        #[serde(deserialize_with = "seconds")]
        expires_on: i64,
        #[serde(rename = "token_type")]
        _kind: String,
        #[serde(rename = "resource")]
        _resource: String,
    }
    /// The service sends the Unix time as a text.
    fn seconds<'de, D: Deserializer<'de>>(deserializer: D) -> Result<i64, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(D::Error::custom)
    }

    let is_set = |name| env.var(name).is_some();
    let unsupported = |host: &str| Err(format!("{host} managed identity isn't supported"));
    let secret = env.var("IDENTITY_HEADER");
    let (url, retry) = match env.var("IDENTITY_ENDPOINT") {
        Some(_) if secret.is_some() && is_set("IDENTITY_SERVER_THUMBPRINT") => {
            return unsupported("Service Fabric");
        }
        Some(endpoint) if secret.is_some() => {
            let url = Url::parse(endpoint).map_err(|_| {
                format!(
                    "app service credential IDENTITY_ENDPOINT environment variable must be a valid URL, but is '{endpoint}'"
                )
            })?;
            (url, RETRY)
        }
        Some(_) if is_set("IMDS_ENDPOINT") => return unsupported("Azure Arc"),
        None if is_set("MSI_ENDPOINT") && is_set("MSI_SECRET") => return unsupported("Azure ML"),
        None if is_set("MSI_ENDPOINT") => return unsupported("CloudShell"),
        _ => {
            let url = "http://169.254.169.254/metadata/identity/oauth2/token";
            (Url::parse(url).expect("a valid URL"), METADATA_RETRY)
        }
    };
    let mut request = client()
        .get(url)
        .query(&[("api-version", "2019-08-01"), ("resource", RESOURCE)])
        .header("metadata", "true");
    if let Some(secret) = secret {
        request = request.header("x-identity-header", secret);
    }
    let reply = async {
        let (status, body) = retry.send(request).await?;
        match status.as_u16() {
            200..300 => parse::<Granted>(&body),
            400 => Err("The requested identity has not been assigned to this resource".into()),
            502 | 504 => Err("The request failed due to a gateway error".into()),
            _ => Err(format!("The request failed: {body}")),
        }
    };
    let granted = reply
        .await
        .map_err(|error| credential_error("ManagedIdentityCredential", &error))?;
    Ok(Token {
        secret: granted.access_token,
        ends: granted.expires_on,
    })
}

/// The token of the user that is logged in to the Azure CLI.
async fn token_from_cli() -> Result<Token, String> {
    #[derive(Deserialize)]
    struct Granted {
        #[serde(rename = "accessToken")]
        access_token: String,
        expires_on: Option<i64>,
        #[serde(rename = "tokenType")]
        _kind: String,
    }
    // A folder of the system, so that no program of the current folder runs in place of `az`.
    let (shell, option, folder) = if cfg!(windows) {
        let folder =
            std::env::var("SYSTEMROOT").map_err(|_| "SYSTEMROOT environment variable not set")?;
        ("cmd", "/C", folder)
    } else {
        ("/bin/sh", "-c", "/bin".to_owned())
    };
    let output = tokio::process::Command::from(crate::process::command(shell))
        .arg(option)
        .arg(format!(
            "cd {folder} && az account get-access-token -o json --scope {SCOPE}"
        ))
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => format!("{shell:?} wasn't found on PATH"),
            kind => format!("{kind} error: {error}"),
        })?;
    if !output.status.success() {
        let errors = String::from_utf8_lossy(&output.stderr);
        if output.status.code() == Some(127) || errors.contains("' is not recognized") {
            return Err("az not found on PATH".into());
        }
        return Err(errors.into_owned());
    }
    let granted: Granted = parse(&String::from_utf8_lossy(&output.stdout))?;
    Ok(Token {
        secret: granted.access_token,
        ends: granted
            .expires_on
            .ok_or("expires_on field not found. Please use Azure CLI 2.54.0 or newer.")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    fn environment(variables: &[(&str, &str)]) -> Environment {
        let vars = variables.iter();
        Environment {
            vars: vars
                .map(|(name, value)| (name.to_string(), value.to_string()))
                .collect(),
            home: None,
        }
    }

    #[tokio::test]
    async fn an_azure_host_gives_its_identity_token() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/token", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                assert!(socket.read_buf(&mut request).await.unwrap() > 0);
            }
            let body = r#"{"access_token":"managed","expires_on":"4070908800","token_type":"Bearer","resource":"r"}"#;
            let length = body.len();
            let reply = format!("HTTP/1.1 200 OK\r\ncontent-length: {length}\r\n\r\n{body}");
            socket.write_all(reply.as_bytes()).await.unwrap();
            String::from_utf8(request).unwrap()
        });
        let env = environment(&[("IDENTITY_ENDPOINT", &url), ("IDENTITY_HEADER", "word")]);
        let token = token_from_host(&env).await.unwrap();
        assert_eq!(
            (token.secret.as_str(), token.ends),
            ("managed", 4_070_908_800)
        );
        let request = server.await.unwrap();
        assert!(request.starts_with(
            "GET /token?api-version=2019-08-01&resource=https%3A%2F%2Fai.azure.com HTTP/1.1\r\n"
        ));
        for header in ["metadata: true\r\n", "x-identity-header: word\r\n"] {
            assert!(request.contains(header), "{request}");
        }
    }

    #[tokio::test]
    async fn a_setup_that_cannot_work_says_what_each_source_lacks() {
        let env = environment(&[
            ("AZURE_CLIENT_SECRET", "s"),
            ("AZURE_TENANT_ID", "a b"),
            ("AZURE_FEDERATED_TOKEN_FILE", "/nonexistent"),
            ("IDENTITY_ENDPOINT", "nope"),
            ("IDENTITY_HEADER", "h"),
        ]);
        let mut failures = Vec::new();
        assert!(token_from_environment(&env, &mut failures).await.is_none());
        let tenant = "invalid tenant ID a b. You can locate your tenantID by following the instructions listed here: https://learn.microsoft.com/partner-center/find-ids-and-domain-names";
        assert_eq!(
            failures,
            [
                format!("workload identity: {tenant}"),
                format!("client secret: {tenant}")
            ]
        );
        let host = token_from_host(&env).await.err();
        assert_eq!(
            host.as_deref(),
            Some(
                "app service credential IDENTITY_ENDPOINT environment variable must be a valid URL, but is 'nope'"
            )
        );
    }

    #[test]
    fn an_application_sends_its_proof_in_the_order_of_the_sdk() {
        let env = environment(&[("AZURE_TENANT_ID", "t"), ("AZURE_CLIENT_ID", "c")]);
        let application = Application::with_secret(&env, "s").unwrap();
        assert_eq!(
            application.endpoint.as_str(),
            "https://login.microsoftonline.com/t/oauth2/v2.0/token"
        );
        let form = application.form.iter();
        let form: Vec<_> = form.map(|(name, value)| (*name, value.as_str())).collect();
        assert_eq!(
            form,
            [
                ("client_id", "c"),
                ("client_secret", "s"),
                ("grant_type", "client_credentials"),
                ("scope", SCOPE)
            ]
        );
    }

    #[test]
    fn a_server_can_ask_to_wait() {
        let wait = |name: &'static str, value: &str| {
            let mut headers = HeaderMap::new();
            headers.insert(name, value.parse().unwrap());
            retry_after(&headers)
        };
        assert_eq!(wait("retry-after", "3"), Some(Duration::from_secs(3)));
        assert_eq!(
            wait("retry-after-ms", "40"),
            Some(Duration::from_millis(40))
        );
        let past = "Mon, 01 Jan 2024 00:00:00 GMT";
        assert_eq!(wait("retry-after", past), Some(Duration::ZERO));
        assert_eq!(wait("retry-after", "soon"), None);
    }
}
