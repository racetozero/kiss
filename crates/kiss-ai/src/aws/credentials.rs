//! The search for credentials: the environment, the shared configuration files, a web identity, the
//! endpoint of a container, and the metadata service of an instance.

use super::profiles::Files;
use super::{Call, CallError, ErrorForm, Keys, NO_XML, Signer, encoded, endpoint, xml_text};
use crate::environment::Environment;
use kiss_net::{Method, Response};
use serde_json::{Map, Value};
use std::fmt;
use std::time::Duration;

/// Why a source has no credential, in the words of the SDK.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum CredentialError {
    /// The source is not set up, so the next one gets its turn.
    NotLoaded(String),
    /// The source is set up in a way that cannot work.
    Invalid(String),
    /// The source gave an error.
    Provider(String),
    /// The source gave something that is not a credential.
    Unhandled(String),
    /// The text says all.
    Other(String),
}

impl fmt::Display for CredentialError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (kind, text) = match self {
            Self::NotLoaded(text) => ("the credential provider was not enabled", text),
            Self::Invalid(text) => ("the credentials provider was not properly configured", text),
            Self::Provider(text) => ("an error occurred while loading credentials", text),
            Self::Unhandled(text) => ("unexpected credentials error", text),
            Self::Other(text) => return f.write_str(text),
        };
        f.write_str(kind)?;
        if text.is_empty() {
            return Ok(());
        }
        write!(f, ": {text}")
    }
}

impl From<CallError> for CredentialError {
    fn from(error: CallError) -> Self {
        Self::Provider(match error {
            CallError::Dispatch(error) => error.as_cause(),
            CallError::Refused(text) => text,
        })
    }
}

pub(super) type Result<T> = std::result::Result<T, CredentialError>;

/// What proves to Bedrock who asks.
pub(crate) enum Authorization {
    Bearer(String),
    Keys(Keys),
}

/// Finds a credential for a request to Bedrock in `region`. `profile` names the profile, and
/// `token` is the saved API key.
pub(crate) async fn authorize(
    env: &Environment,
    region: &str,
    profile: Option<&str>,
    token: Option<&str>,
) -> Result<Authorization> {
    /// The limit that the SDK computes from its limits for one request.
    const LIMIT: Duration = Duration::from_millis(21_600);
    let search = Search {
        env,
        region,
        profile,
        files: Files::read(env),
    };
    let find = async {
        if !search.prefers_bearer() {
            return search.keys().await.map(Authorization::Keys);
        }
        let token = match token.or_else(|| env.var("AWS_BEARER_TOKEN_BEDROCK")) {
            Some(token) => token.to_owned(),
            None => search.sso_bearer().await?,
        };
        Ok(Authorization::Bearer(token))
    };
    tokio::time::timeout(LIMIT, find).await.unwrap_or_else(|_| {
        Err(CredentialError::Other(format!(
            "identity resolver timed out after {LIMIT:?}"
        )))
    })
}

/// The sources of the default chain, with the names that an error gives them.
#[derive(Debug, Clone, Copy)]
enum Source {
    Environment,
    Profile,
    WebIdentityToken,
    EcsContainer,
    Ec2InstanceMetadata,
}

pub(super) struct Search<'a> {
    pub env: &'a Environment,
    pub region: &'a str,
    /// The profile that a setting of kiss names.
    pub profile: Option<&'a str>,
    pub files: Result<Files>,
}

impl Search<'_> {
    /// Whether a bearer token goes before keys. As in the SDK, that takes a setting: the token
    /// variable of Bedrock, or a preference in the environment or in the profile. Without one, a
    /// saved API key is not used, and the keys of the chain sign the request.
    fn prefers_bearer(&self) -> bool {
        if self.env.var("AWS_BEARER_TOKEN_BEDROCK").is_some() {
            return true;
        }
        let in_profile = || {
            let profile = self.profile.unwrap_or("default");
            let settings = self.files.as_ref().ok()?.profiles.get(profile)?;
            settings.get("auth_scheme_preference").map(String::as_str)
        };
        let order = self.env.filled("AWS_AUTH_SCHEME_PREFERENCE");
        order
            .or_else(in_profile)
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .find(|scheme| matches!(*scheme, "httpBearerAuth" | "sigv4"))
            == Some("httpBearerAuth")
    }

    /// The keys of the first source that has some.
    async fn keys(&self) -> Result<Keys> {
        let mut tried = "no credentials found in chain. Attempted:".to_owned();
        for source in [
            Source::Environment,
            Source::Profile,
            Source::WebIdentityToken,
            Source::EcsContainer,
            Source::Ec2InstanceMetadata,
        ] {
            let found = match source {
                Source::Environment => self.keys_from_environment(),
                Source::Profile => self.keys_from_profile().await,
                Source::WebIdentityToken => self.keys_from_web_identity().await,
                Source::EcsContainer => self.keys_from_container().await,
                Source::Ec2InstanceMetadata => self.keys_from_instance().await,
            };
            match found {
                Err(error @ CredentialError::NotLoaded(_)) => {
                    tried.push_str(&format!("\n  {source:?}: {error}"));
                }
                found => return found,
            }
        }
        Err(CredentialError::NotLoaded(tried))
    }

    pub(super) fn keys_from_environment(&self) -> Result<Keys> {
        let secret = self
            .env
            .filled("AWS_SECRET_ACCESS_KEY")
            .or_else(|| self.env.filled("SECRET_ACCESS_KEY"));
        let Some((id, secret)) = self.env.filled("AWS_ACCESS_KEY_ID").zip(secret) else {
            return Err(CredentialError::NotLoaded(
                "environment variable not set".into(),
            ));
        };
        let token = self.env.var("AWS_SESSION_TOKEN").unwrap_or_default();
        Ok(Keys {
            id: id.into(),
            secret: secret.into(),
            token: token.trim().into(),
        })
    }

    async fn keys_from_web_identity(&self) -> Result<Keys> {
        let Some(file) = self.env.var("AWS_WEB_IDENTITY_TOKEN_FILE") else {
            return Err(CredentialError::NotLoaded(
                "$AWS_WEB_IDENTITY_TOKEN_FILE was not set".into(),
            ));
        };
        let Some(role) = self.env.var("AWS_ROLE_ARN") else {
            return Err(CredentialError::NotLoaded(
                "AWS_ROLE_ARN environment variable must be set".into(),
            ));
        };
        let session = session_name(self.env.var("AWS_ROLE_SESSION_NAME"), "web-identity-token");
        self.assume_role_with_file(file, role, &session).await
    }

    /// Changes the token in `file` into the keys of a role.
    pub(super) async fn assume_role_with_file(
        &self,
        file: &str,
        role: &str,
        session: &str,
    ) -> Result<Keys> {
        let token =
            std::fs::read(file).map_err(|error| CredentialError::Provider(error.to_string()))?;
        let token = String::from_utf8(token).map_err(|_| {
            CredentialError::Unhandled("WebIdentityToken was not valid UTF-8".into())
        })?;
        let fields = [
            ("RoleArn", role),
            ("RoleSessionName", session),
            ("WebIdentityToken", token.as_str()),
        ];
        self.ask_sts("AssumeRoleWithWebIdentity", &fields, None)
            .await
    }

    /// Asks the Security Token Service for the keys of a role. `keys` sign the request.
    pub(super) async fn ask_sts(
        &self,
        action: &str,
        fields: &[(&str, &str)],
        keys: Option<Keys>,
    ) -> Result<Keys> {
        let mut body = format!("Action={action}&Version=2011-06-15");
        for (name, value) in fields {
            body.push_str(&format!("&{name}={}", encoded(value)));
        }
        let call = Call {
            method: Method::POST,
            endpoint: endpoint(self.env, "STS", "sts", self.region),
            path: "/".into(),
            headers: vec![(
                "content-type",
                "application/x-www-form-urlencoded".to_owned(),
            )],
            body: body.into(),
            signer: keys.map(|keys| Signer {
                keys,
                service: "sts",
                region: self.region.to_owned(),
            }),
            errors: ErrorForm::Xml,
        };
        let reply = body_of(call.send().await?).await?;
        if !reply.contains('<') {
            return Err(CredentialError::Provider(format!(
                "service error: unhandled error: {NO_XML}"
            )));
        }
        let keys = xml_text(&reply, "AccessKeyId").zip(xml_text(&reply, "SecretAccessKey"));
        let Some((id, secret)) = keys else {
            return Err(CredentialError::Unhandled(
                "STS credentials must be defined".into(),
            ));
        };
        let token = xml_text(&reply, "SessionToken").unwrap_or_default();
        Ok(Keys { id, secret, token })
    }
}

pub(super) async fn body_of(response: Response) -> Result<String> {
    response
        .text()
        .await
        .map_err(|error| CredentialError::Provider(crate::api::with_causes(&error)))
}

pub(super) fn session_name(own: Option<&str>, base: &str) -> String {
    match own {
        Some(name) => name.to_owned(),
        None => format!("{base}-{}", crate::now_ms()),
    }
}

/// Runs the command of a `credential_process` in a shell and reads the JSON that it prints.
pub(super) async fn keys_from_process(command: &str) -> Result<Keys> {
    let failed =
        |what: String| CredentialError::Provider(format!("Error retrieving credentials{what}"));
    #[cfg(windows)]
    let mut shell = {
        // `cmd.exe` takes the outer quotes off, and does not know the escapes of `arg`.
        let mut shell = tokio::process::Command::from(crate::process::command("cmd.exe"));
        shell.arg("/C").raw_arg(format!("\"{command}\""));
        shell
    };
    #[cfg(not(windows))]
    let mut shell = {
        let mut shell = tokio::process::Command::from(crate::process::command("sh"));
        shell.args(["-c", command]);
        shell
    };
    let output = shell
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|error| failed(format!(" from external process: {error}")))?;
    if !output.status.success() {
        return Err(failed(format!(
            ": external process exited with code {}. Stderr: {}",
            output.status,
            std::str::from_utf8(&output.stderr).unwrap_or("could not decode stderr as UTF-8")
        )));
    }
    let output = std::str::from_utf8(&output.stdout).map_err(|error| {
        failed(format!(
            " from external process: could not decode output as UTF-8: {error}"
        ))
    })?;
    let unread = |why: String| {
        failed(format!(
            " from external process, could not parse response: {why}"
        ))
    };
    let reply = KeyReply::parse(output).map_err(unread)?;
    match reply
        .member(&["Version"])
        .filter(|version| version.is_number())
    {
        None => return Err(unread(missing("Version"))),
        Some(version) if version.as_i64() != Some(1) => {
            return Err(unread(format!(
                "Invalid field in response: `version`. unknown version number: {version}"
            )));
        }
        Some(_) => {}
    }
    reply.keys(false).map_err(unread)
}

fn missing(field: &str) -> String {
    format!("Expected field `{field}` in response but it was missing")
}

/// The JSON form of keys that a process, a container and an instance give. The names of its members
/// count in any case.
pub(super) struct KeyReply(Map<String, Value>);

impl KeyReply {
    pub fn parse(text: &str) -> std::result::Result<Self, String> {
        match serde_json::from_str(text) {
            Ok(Value::Object(members)) => Ok(Self(members)),
            Err(_) if text.trim_start().starts_with('{') => {
                Err("expected object key, found: None".into())
            }
            Err(_) if !text.trim_start().starts_with('[') && !text.trim().is_empty() => {
                Err(format!(
                    "invalid JSON in response: {}",
                    super::unexpected_token(text)
                ))
            }
            _ => Err("invalid JSON in response: expected a JSON document starting with `{`".into()),
        }
    }

    fn member(&self, names: &[&str]) -> Option<&Value> {
        let known = |key: &str| names.iter().any(|name| key.eq_ignore_ascii_case(name));
        let (_, value) = self.0.iter().find(|(key, _)| known(key))?;
        Some(value)
    }

    fn text(&self, names: &[&str]) -> Option<&str> {
        self.member(names)?.as_str()
    }

    /// The code and the message, when this is an error in place of keys.
    pub fn error(&self) -> Option<(&str, &str)> {
        let code = self.text(&["Code"]).filter(|code| *code != "Success")?;
        Some((code, self.text(&["Message"]).unwrap_or("no message")))
    }

    /// A temporary pair must have a token and an end.
    pub fn keys(&self, temporary: bool) -> std::result::Result<Keys, String> {
        let need = |field: &str| self.text(&[field]).ok_or_else(|| missing(field));
        let id = need("AccessKeyId")?;
        let secret = need("SecretAccessKey")?;
        let token = self.text(&["Token", "SessionToken"]);
        let end = self.text(&["Expiration", "ExpiresAt"]);
        if temporary && token.is_none() {
            return Err(missing("Token"));
        }
        match end {
            None if temporary => return Err(missing("Expiration")),
            Some(end) if temporary && end.parse::<jiff::Timestamp>().is_err() => {
                return Err("Invalid field in response: `Expiration`. invalid date-time: Smithy does not support timezone offsets in RFC-3339 date times".into());
            }
            _ => {}
        }
        Ok(Keys {
            id: id.into(),
            secret: secret.into(),
            token: token.unwrap_or_default().into(),
        })
    }
}
