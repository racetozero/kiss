//! IAM Identity Center: the tokens that `aws sso login` leaves in `~/.aws/sso/cache`, and the keys
//! of a role that they open.

use super::credentials::{CredentialError, Result, Search, body_of};
use super::profiles::{Files, Settings, bad_profile};
use super::{Call, CallError, ErrorForm, Keys, encoded, endpoint, sign::hex};
use jiff::Timestamp;
use kiss_net::Method;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha1::{Digest as _, Sha1};
use std::path::Path;

/// Where to sign in.
struct Session<'a> {
    /// The name of an `sso-session`. A profile from before those has none.
    name: Option<&'a str>,
    region: &'a str,
    start_url: &'a str,
}

/// A file of the cache, as the AWS CLI writes it.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CachedToken {
    access_token: String,
    expires_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    refresh_token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    client_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    client_secret: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    registration_expires_at: Option<String>,
    region: String,
    start_url: String,
}

/// The reply to a refresh.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FreshToken {
    access_token: String,
    #[serde(default)]
    expires_in: i64,
    refresh_token: Option<String>,
}

impl Search<'_> {
    /// The keys of the role that `profile` names.
    pub(super) async fn keys_from_sso(
        &self,
        files: &Files,
        profile: &Settings,
        name: &str,
    ) -> Result<Keys> {
        let setting = |name: &str| profile.get(name).map(String::as_str);
        let session = setting("sso_session");
        let shared = match session {
            None => profile,
            Some(session) => {
                for setting in ["sso_start_url", "sso_region"] {
                    if profile.contains_key(setting) {
                        return Err(bad_profile(format!(
                            "profile `{name}` has invalid SSO config: `{setting}` can only be specified in the [sso-session] config when a session name is given"
                        )));
                    }
                }
                files.sessions.get(session).ok_or_else(|| {
                    bad_profile(format!(
                        "sso-session named `{session}` (referenced by profile `{name}`) was not found"
                    ))
                })?
            }
        };
        let half = |have: &str, lacks: &str| {
            Err(bad_profile(format!(
                "profile `{name}` has invalid SSO config: if `{have}` is set, then `{lacks}` must also be set"
            )))
        };
        let target = match (setting("sso_account_id"), setting("sso_role_name")) {
            (Some(account), Some(role)) => Some((account, role)),
            (Some(_), None) => return half("sso_account_id", "sso_role_name"),
            (None, Some(_)) => return half("sso_role_name", "sso_account_id"),
            (None, None) => None,
        };
        let need = |setting: &str| {
            shared.get(setting).ok_or_else(|| {
                CredentialError::NotLoaded(format!(
                    "profile `{name}` was not defined: `{setting}` was missing"
                ))
            })
        };
        let session = Session {
            name: session,
            region: need("sso_region")?,
            start_url: need("sso_start_url")?,
        };
        let Some((account, role)) = target else {
            return Err(CredentialError::NotLoaded("selected profile will resolve an access token instead of credentials due to `sso_account_id` and `sso_role_name` not being specified; to retrieve credentials, both must be specified".into()));
        };
        let token = self.sso_token(&session).await?;
        let call = Call {
            method: Method::GET,
            endpoint: endpoint(self.env, "SSO", "portal.sso", session.region),
            path: format!(
                "/federation/credentials?role_name={}&account_id={}",
                encoded(role),
                encoded(account)
            ),
            headers: vec![("x-amz-sso_bearer_token", token)],
            body: Default::default(),
            signer: None,
            errors: ErrorForm::Json(&[
                "InvalidRequestException",
                "ResourceNotFoundException",
                "TooManyRequestsException",
                "UnauthorizedException",
            ]),
        };
        let reply = body_of(call.send().await?).await?;
        let reply: Value = serde_json::from_str(&reply).unwrap_or_default();
        let keys = &reply["roleCredentials"];
        let useless =
            |why: &str| CredentialError::Provider(format!("unexpected credentials error: {why}"));
        if keys.is_null() {
            return Err(useless("SSO did not return credentials"));
        }
        let need = |member: &str, missing: &str| match keys[member].as_str() {
            Some(text) => Ok(text.to_owned()),
            None => Err(useless(missing)),
        };
        Ok(Keys {
            id: need("accessKeyId", "no access key id in response")?,
            secret: need("secretAccessKey", "no secret key in response")?,
            token: keys["sessionToken"].as_str().unwrap_or_default().into(),
        })
    }

    /// The token for a request that must have one, but was given none: the profile must name an SSO
    /// session.
    pub(super) async fn sso_bearer(&self) -> Result<String> {
        let refused = |why: String| {
            CredentialError::Other(format!(
                "the access token provider was not properly configured: {why}"
            ))
        };
        let files = self.files.as_ref().map_err(Clone::clone)?;
        let name = self.profile.unwrap_or("default");
        if files.profiles.is_empty() {
            return Err(refused("No profiles were defined".into()));
        }
        let profile = files.profiles.get(name).ok_or_else(|| {
            refused(format!(
                "profile `{name}` was not defined: could not find source profile {name} referenced from the root profile"
            ))
        })?;
        let session = profile.get("sso_session").ok_or_else(|| {
            refused(format!(
                "profile `{name}` did not contain credential information"
            ))
        })?;
        let shared = files.sessions.get(session).ok_or_else(|| {
            refused(format!(
                "sso-session named `{session}` (referenced by profile `{name}`) was not found"
            ))
        })?;
        let setting = |name: &str| shared.get(name).map_or("", String::as_str);
        self.sso_token(&Session {
            name: Some(session),
            region: setting("sso_region"),
            start_url: setting("sso_start_url"),
        })
        .await
        .map_err(|error| match error {
            CredentialError::Provider(text) => CredentialError::Other(text),
            error => error,
        })
    }

    /// The access token of the cache. The one of a named session is refreshed when it ends soon.
    async fn sso_token(&self, session: &Session<'_>) -> Result<String> {
        const LEAD: &str = "an error occurred while loading an access token: ";
        // For a named session the SDK does not say what is wrong with the file.
        let unusable = |why: String| {
            CredentialError::Provider(match session.name {
                Some(_) => format!("{LEAD}failed to load the cached SSO token"),
                None => why,
            })
        };
        let Some(home) = &self.env.home else {
            return Err(unusable("couldn't resolve a home directory".into()));
        };
        let file = hex(&Sha1::digest(session.name.unwrap_or(session.start_url)));
        let path = home.join(format!(".aws/sso/cache/{file}.json"));
        let mut token = CachedToken::read(&path, session).map_err(unusable)?;
        if session.name.is_none() {
            return Ok(token.access_token);
        }
        let invalid = |_| {
            unusable("invalid value for the `expiresAt` field in the cached SSO token file".into())
        };
        let end = token.expires_at.parse::<Timestamp>().map_err(invalid)?;
        let registered = token
            .registration_expires_at
            .as_ref()
            .and_then(|end| end.parse::<Timestamp>().ok());
        let now = Timestamp::now();
        let proof = match (&token.client_id, &token.client_secret, &token.refresh_token) {
            (Some(id), Some(secret), Some(refresh)) if registered.is_some_and(|end| end > now) => {
                Some(json!({
                    "clientId": id,
                    "clientSecret": secret,
                    "grantType": "refresh_token",
                    "refreshToken": refresh,
                }))
            }
            _ => None,
        };
        let Some(proof) = proof else {
            if end <= now {
                return Err(CredentialError::Provider(format!(
                    "{LEAD}the SSO token has expired and cannot be refreshed"
                )));
            }
            return Ok(token.access_token);
        };
        if end.as_second() - 5 * 60 > now.as_second() {
            return Ok(token.access_token);
        }
        // A refresh that fails leaves the old token, which can be valid for a few minutes more.
        let Ok(fresh) = self.refresh_sso(session, &proof).await else {
            return Ok(token.access_token);
        };
        // A hundred years, so that no reply gives a date that cannot be written.
        const LONGEST: i64 = 3_155_760_000;
        let end = now.as_second() + fresh.expires_in.clamp(0, LONGEST);
        token.access_token = fresh.access_token;
        token.expires_at = Timestamp::from_second(end).unwrap_or(now).to_string();
        token.refresh_token = fresh.refresh_token.or(token.refresh_token);
        let text = serde_json::to_string(&token).expect("a token is plain text");
        std::fs::write(&path, text).map_err(|_| unusable(String::new()))?;
        Ok(token.access_token)
    }

    async fn refresh_sso(
        &self,
        session: &Session<'_>,
        proof: &Value,
    ) -> std::result::Result<FreshToken, CallError> {
        let call = Call {
            method: Method::POST,
            endpoint: endpoint(self.env, "SSO_OIDC", "oidc", session.region),
            path: "/token".into(),
            headers: vec![("content-type", "application/json".to_owned())],
            body: proof.to_string().into(),
            signer: None,
            errors: ErrorForm::Json(&[]),
        };
        let refused = |error: kiss_net::Error| CallError::Refused(error.to_string());
        call.send().await?.json().await.map_err(refused)
    }
}

impl CachedToken {
    /// The names of the members count in any case.
    fn read(path: &Path, session: &Session) -> std::result::Result<Self, String> {
        let text = std::fs::read(path)
            .map_err(|error| format!("failed to read `{}`: {error}", path.display()))?;
        let Ok(Value::Object(members)) = serde_json::from_slice(&text) else {
            return Err("invalid JSON in cached SSO token file".into());
        };
        let member = |name: &str| {
            let (_, value) = members
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(name))?;
            value.as_str().map(str::to_owned)
        };
        let need = |name: &str| {
            member(name).ok_or_else(|| format!("missing field `{name}` in cached SSO token file"))
        };
        Ok(Self {
            access_token: need("accessToken")?,
            expires_at: need("expiresAt")?,
            refresh_token: member("refreshToken"),
            client_id: member("clientId"),
            client_secret: member("clientSecret"),
            registration_expires_at: member("registrationExpiresAt"),
            region: session.region.to_owned(),
            start_url: session.start_url.to_owned(),
        })
    }
}
