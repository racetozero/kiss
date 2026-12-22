//! Google AI Ultra plan sign-in, as in Pi v1.9.0: Google OAuth for a
//! `Desktop app` client with a loopback redirect, PKCE, and DPoP (RFC 9449).
//! Google binds the refresh token to a P-256 key created on this machine, and
//! every call to the token endpoint carries a proof signed with that key.
//! Model calls use the access token as a plain bearer token.

use super::OAuthCredential;
use anyhow::{Context as _, Result, bail};
use aws_lc_rs::encoding::AsBigEndian as _;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair as _};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rand::RngCore as _;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use std::time::Duration;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use url::Url;

pub const PROVIDER: &str = "google-ai-ultra";

/// Google's branding rules ask for this notice at sign-in.
pub const UNPAID_SERVICES_NOTICE: &str = "Requests on the Google AI Ultra plan follow Google's Unpaid Services terms: Google may log and review prompts and responses. See https://ai.google.dev/gemini-api/terms#unpaid-services";

const QUOTA_SCOPE: &str = "https://www.googleapis.com/auth/generative-language.peruserquota";
const CALLBACK_PATH: &str = "/oauth2callback";
const SIGN_IN_AGAIN: &str = "your Google AI Ultra plan sign-in is no longer valid (Google ends it after 7 days or when access is revoked). Run `kiss login google-ai-ultra` or `/login google-ai-ultra` to sign in again";

#[derive(Debug, Clone)]
pub struct OAuthConfig {
    pub authorize_url: String,
    pub token_url: String,
    pub client_id: String,
    pub client_secret: String,
    /// Long enough to finish a plan upgrade checkout in the browser.
    pub timeout: Duration,
}

impl Default for OAuthConfig {
    /// Pi's Google `Desktop app` client. The secret of an installed app is
    /// public by design (RFC 8252 8.5); the loopback redirect, PKCE, and DPoP
    /// protect the sign-in.
    fn default() -> Self {
        Self {
            authorize_url: "https://accounts.google.com/o/oauth2/v2/auth".into(),
            token_url: "https://oauth2.googleapis.com/token".into(),
            client_id: "1023131902207-qip7ip8p3hl0hi4cptjkv2dkigkt03om.apps.googleusercontent.com"
                .into(),
            client_secret: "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".into(),
            timeout: Duration::from_secs(10 * 60),
        }
    }
}

/// The P-256 DPoP key, stored in the credential as a JWK. The proof header
/// gets only the public fields; Google rejects `ext` and `key_ops`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DpopKey {
    pub kty: String,
    pub crv: String,
    pub x: String,
    pub y: String,
    pub d: String,
}

impl DpopKey {
    fn generate() -> Result<Self> {
        let pair = EcdsaKeyPair::generate(&ECDSA_P256_SHA256_FIXED_SIGNING)
            .map_err(|_| anyhow::anyhow!("could not create the Google sign-in DPoP key"))?;
        // Uncompressed SEC1 point: 0x04 || x || y.
        let point = pair.public_key().as_ref();
        let private = pair
            .private_key()
            .as_be_bytes()
            .map_err(|_| anyhow::anyhow!("could not export the Google sign-in DPoP key"))?;
        Ok(Self {
            kty: "EC".into(),
            crv: "P-256".into(),
            x: URL_SAFE_NO_PAD.encode(&point[1..33]),
            y: URL_SAFE_NO_PAD.encode(&point[33..65]),
            d: URL_SAFE_NO_PAD.encode(private.as_ref()),
        })
    }

    fn key_pair(&self) -> Result<EcdsaKeyPair> {
        let decode = |value: &str| URL_SAFE_NO_PAD.decode(value).ok();
        let (Some(x), Some(y), Some(d)) = (decode(&self.x), decode(&self.y), decode(&self.d))
        else {
            bail!(SIGN_IN_AGAIN)
        };
        let point = [&[4_u8][..], &x, &y].concat();
        EcdsaKeyPair::from_private_key_and_public_key(&ECDSA_P256_SHA256_FIXED_SIGNING, &d, &point)
            .map_err(|_| anyhow::anyhow!(SIGN_IN_AGAIN))
    }

    /// A DPoP proof for a POST to `token_url`. The signature is raw R||S, the
    /// form Google requires.
    fn proof(&self, token_url: &str, jti: &str, nonce: Option<&str>, iat: i64) -> Result<String> {
        let header = json!({
            "typ": "dpop+jwt",
            "alg": "ES256",
            "jwk": {"kty": self.kty, "crv": self.crv, "x": self.x, "y": self.y},
        });
        let mut payload = json!({"jti": jti, "htm": "POST", "htu": token_url, "iat": iat});
        if let Some(nonce) = nonce {
            payload["nonce"] = json!(nonce);
        }
        let input = format!(
            "{}.{}",
            URL_SAFE_NO_PAD.encode(header.to_string()),
            URL_SAFE_NO_PAD.encode(payload.to_string())
        );
        let signature = self
            .key_pair()?
            .sign(&SystemRandom::new(), input.as_bytes())
            .map_err(|_| anyhow::anyhow!("could not sign the Google sign-in DPoP proof"))?;
        Ok(format!(
            "{input}.{}",
            URL_SAFE_NO_PAD.encode(signature.as_ref())
        ))
    }
}

#[derive(Debug, Clone)]
pub struct PendingAuthorization {
    pub authorization_url: String,
    redirect_uri: String,
    verifier: String,
    state: String,
    nonce: String,
    dpop_key: DpopKey,
}

fn random_token(length: usize) -> String {
    let mut bytes = vec![0_u8; length];
    rand::rng().fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

fn now_seconds() -> i64 {
    jiff::Timestamp::now().as_second()
}

/// Start a sign-in that Google redirects to `redirect_uri`, a loopback URL.
pub fn start_authorization(
    config: &OAuthConfig,
    redirect_uri: &str,
) -> Result<PendingAuthorization> {
    let verifier = random_token(64);
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let state = random_token(32);
    let nonce = random_token(32);
    let mut url = Url::parse(&config.authorize_url)?;
    url.query_pairs_mut()
        .append_pair("client_id", &config.client_id)
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("response_type", "code")
        .append_pair("scope", &format!("openid email profile {QUOTA_SCOPE}"))
        .append_pair("code_challenge", &challenge)
        .append_pair("code_challenge_method", "S256")
        .append_pair("state", &state)
        .append_pair("nonce", &nonce);
    Ok(PendingAuthorization {
        authorization_url: url.into(),
        redirect_uri: redirect_uri.into(),
        verifier,
        state,
        nonce,
        dpop_key: DpopKey::generate()?,
    })
}

/// The authorization code from the URL Google redirected to, after checking
/// that it belongs to this sign-in.
fn callback_code(pending: &PendingAuthorization, input: &str) -> Result<String> {
    let input = input.trim();
    let url = Url::parse(input)
        .or_else(|_| Url::parse(&format!("http://127.0.0.1/?{}", input.trim_start_matches('?'))))
        .context("the pasted text is not a URL. Paste the full URL from the browser's address bar after you allow access")?;
    let param = |name: &str| {
        url.query_pairs()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.into_owned())
    };
    if param("state").as_deref() != Some(pending.state.as_str()) {
        bail!(
            "the Google sign-in URL is from another sign-in (state mismatch). Paste the URL from the browser window that this sign-in opened, or start the sign-in again"
        )
    }
    match param("error").as_deref() {
        Some("access_denied") => bail!("Google sign-in was canceled in the browser"),
        Some(error) => bail!(
            "Google sign-in failed: {}",
            param("error_description").unwrap_or_else(|| error.into())
        ),
        None => {}
    }
    param("code").filter(|code| !code.is_empty()).context(
        "the Google sign-in URL has no authorization code. Paste the full URL from the browser's address bar after you allow access",
    )
}

struct TokenResponse {
    status: u16,
    body: Value,
    nonce: Option<String>,
    /// Google's clock in Unix seconds, from the `Date` header.
    server_time: Option<i64>,
}

impl TokenResponse {
    fn error(&self) -> &str {
        self.body["error"].as_str().unwrap_or_default()
    }

    fn describe(&self, prefix: &str) -> anyhow::Error {
        anyhow::anyhow!(
            "{prefix}: HTTP {} {} {}",
            self.status,
            self.error(),
            self.body["error_description"].as_str().unwrap_or_default()
        )
    }
}

async fn post_token(
    config: &OAuthConfig,
    params: &[(&str, &str)],
    proof: String,
    cancel: &CancellationToken,
) -> Result<TokenResponse> {
    let mut form = params.to_vec();
    form.push(("client_id", &config.client_id));
    form.push(("client_secret", &config.client_secret));
    let request = crate::stream::http_client()
        .post(&config.token_url)
        .header("accept", "application/json")
        .header("DPoP", proof)
        .form(&form)
        .timeout(Duration::from_secs(30))
        .send();
    let response = tokio::select! {
        response = request => response?,
        _ = cancel.cancelled() => bail!("login cancelled"),
    };
    let status = response.status().as_u16();
    let header = |name: &str| {
        response
            .headers()
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string)
    };
    let nonce = header("dpop-nonce");
    let server_time = header("date")
        .and_then(|date| jiff::fmt::rfc2822::parse(&date).ok())
        .map(|time| time.timestamp().as_second());
    let text = response.text().await.unwrap_or_default();
    let body = serde_json::from_str(&text)
        .unwrap_or_else(|_| json!({"error": format!("HTTP {status}"), "error_description": text}));
    Ok(TokenResponse {
        status,
        body,
        nonce,
        server_time,
    })
}

/// When to refresh: Google's docs ask for a refresh 5 minutes before the
/// token expires, and `OAuthCredential::is_expired` adds 1 minute.
fn expiry(body: &Value) -> i64 {
    jiff::Timestamp::now().as_millisecond() + body["expires_in"].as_i64().unwrap_or(3599) * 1000
        - 4 * 60 * 1000
}

/// Check the ID token's issuer, audience, expiry, and nonce, as Google's
/// docs require. The token comes straight from Google's token endpoint over
/// TLS, so the claims are read without checking the signature (OpenID
/// Connect Core 3.1.3.7).
fn check_id_token(id_token: Option<&str>, nonce: &str, client_id: &str) -> Result<()> {
    let claims = id_token
        .and_then(|token| token.split('.').nth(1))
        .and_then(|part| URL_SAFE_NO_PAD.decode(part.trim_end_matches('=')).ok())
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .context("Google sign-in returned no readable ID token. Start the sign-in again")?;
    let issuer_ok = matches!(
        claims["iss"].as_str(),
        Some("https://accounts.google.com" | "accounts.google.com")
    );
    let not_expired = claims["exp"].as_i64().unwrap_or(0) > now_seconds() - 60;
    if !issuer_ok
        || claims["aud"].as_str() != Some(client_id)
        || claims["nonce"].as_str() != Some(nonce)
        || !not_expired
    {
        bail!(
            "Google sign-in returned an ID token that failed validation (issuer, audience, nonce, or expiry). Start the sign-in again"
        )
    }
    Ok(())
}

async fn exchange(
    config: &OAuthConfig,
    pending: &PendingAuthorization,
    code: &str,
    cancel: &CancellationToken,
) -> Result<OAuthCredential> {
    // The code-exchange proof uses the code's hash as jti; a random jti fails
    // and burns the single-use code.
    let jti = URL_SAFE_NO_PAD.encode(Sha256::digest(code.as_bytes()));
    let proof = pending
        .dpop_key
        .proof(&config.token_url, &jti, None, now_seconds())?;
    let response = post_token(
        config,
        &[
            ("grant_type", "authorization_code"),
            ("code", code),
            ("code_verifier", &pending.verifier),
            ("redirect_uri", &pending.redirect_uri),
        ],
        proof,
        cancel,
    )
    .await?;
    let body = &response.body;
    let (Some(access), Some(refresh)) = (
        body["access_token"].as_str(),
        body["refresh_token"].as_str(),
    ) else {
        return Err(response.describe("Google sign-in failed"));
    };
    if response.status != 200 {
        return Err(response.describe("Google sign-in failed"));
    }
    if !body["scope"]
        .as_str()
        .unwrap_or_default()
        .split(' ')
        .any(|scope| scope == QUOTA_SCOPE)
    {
        bail!(
            "Google did not grant access to the Google AI Ultra plan. Sign in again and allow access to the Gemini API quota when Google asks"
        )
    }
    check_id_token(body["id_token"].as_str(), &pending.nonce, &config.client_id)?;
    Ok(OAuthCredential {
        kind: "oauth".into(),
        access: access.into(),
        refresh: refresh.into(),
        expires: expiry(body),
        account_id: String::new(),
        client_id: None,
        available_model_ids: None,
        dpop_key: Some(Box::new(pending.dpop_key.clone())),
        dpop_nonce: None,
        gateway: None,
    })
}

/// Finish a sign-in from the URL Google redirected the browser to.
pub async fn finish_authorization(
    config: &OAuthConfig,
    pending: &PendingAuthorization,
    input: &str,
    cancel: &CancellationToken,
) -> Result<OAuthCredential> {
    let code = callback_code(pending, input)?;
    exchange(config, pending, &code, cancel).await
}

/// Sign in through a loopback redirect on a free port. Desktop app clients
/// accept any port, and Google does not allow `0.0.0.0`.
pub async fn login_browser(
    config: &OAuthConfig,
    cancel: &CancellationToken,
    show_url: impl FnOnce(&str),
) -> Result<OAuthCredential> {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let redirect_uri = format!(
        "http://127.0.0.1:{}{CALLBACK_PATH}",
        listener.local_addr()?.port()
    );
    let pending = start_authorization(config, &redirect_uri)?;
    show_url(&pending.authorization_url);
    let deadline = tokio::time::sleep(config.timeout);
    tokio::pin!(deadline);
    loop {
        let (mut socket, _) = tokio::select! {
            result = listener.accept() => result?,
            _ = cancel.cancelled() => bail!("login cancelled"),
            _ = &mut deadline => bail!("Google AI Ultra sign-in timed out after {} minutes. Run the login again and finish it in the browser", config.timeout.as_secs() / 60),
        };
        let mut request = vec![0_u8; 16 * 1024];
        let length = socket.read(&mut request).await.unwrap_or(0);
        let url = String::from_utf8_lossy(&request[..length])
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|target| Url::parse(&redirect_uri).ok()?.join(target).ok());
        let (status, page, result) = match url {
            None => ("400 Bad Request", "Bad request.", None),
            Some(url) if url.path() != CALLBACK_PATH => ("404 Not Found", "Not found.", None),
            Some(url)
                if url
                    .query_pairs()
                    .find(|(key, _)| key == "state")
                    .map(|(_, v)| v)
                    != Some(pending.state.as_str().into()) =>
            {
                ("400 Bad Request", "State mismatch.", None)
            }
            Some(url) => {
                let result = finish_authorization(config, &pending, url.as_str(), cancel).await;
                if result.is_ok() {
                    (
                        "200 OK",
                        "Google AI Ultra plan connected. You can close this window.",
                        Some(result),
                    )
                } else {
                    (
                        "400 Bad Request",
                        "Google AI Ultra sign-in failed. Return to KISS for details.",
                        Some(result),
                    )
                }
            }
        };
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}",
            page.len()
        );
        let _ = socket.write_all(response.as_bytes()).await;
        if let Some(result) = result {
            return result;
        }
    }
}

/// Get a new access token. Two rejections are fixed by one retry each, in
/// either order: `use_dpop_nonce` with a fresh nonce (also the first refresh
/// after sign-in), and `invalid_dpop_proof` from a clock more than 10 s ahead
/// of Google's, retried with the time from the response's `Date` header.
pub async fn refresh(
    credential: &OAuthCredential,
    config: &OAuthConfig,
) -> Result<OAuthCredential> {
    let key = credential.dpop_key.as_ref().context(SIGN_IN_AGAIN)?;
    let cancel = CancellationToken::new();
    let mut nonce = credential.dpop_nonce.clone();
    let mut iat = None;
    let post = |nonce: Option<String>, iat: Option<i64>| {
        let proof = key.proof(
            &config.token_url,
            &random_token(24),
            nonce.as_deref(),
            iat.unwrap_or_else(now_seconds),
        );
        let cancel = &cancel;
        async move {
            post_token(
                config,
                &[
                    ("grant_type", "refresh_token"),
                    ("refresh_token", &credential.refresh),
                ],
                proof?,
                cancel,
            )
            .await
        }
    };
    let mut response = post(nonce.clone(), iat).await?;
    for _ in 0..2 {
        if response.error() == "use_dpop_nonce"
            && response.nonce.is_some()
            && response.nonce != nonce
        {
            nonce = response.nonce.clone();
        } else if response.error() == "invalid_dpop_proof"
            && iat.is_none()
            && response.server_time.is_some()
        {
            iat = response.server_time;
        } else {
            break;
        }
        response = post(nonce.clone(), iat).await?;
    }
    let Some(access) = response.body["access_token"]
        .as_str()
        .filter(|_| response.status == 200)
    else {
        // Google's docs name these two as final: the grant expired or was
        // revoked, or the client is no longer allowed for this token.
        if matches!(response.error(), "invalid_grant" | "unauthorized_client") {
            bail!(SIGN_IN_AGAIN)
        }
        return Err(response.describe("Google AI Ultra token refresh failed"));
    };
    Ok(OAuthCredential {
        access: access.into(),
        expires: expiry(&response.body),
        // Keep Google's newest nonce, else the one this request just used.
        dpop_nonce: response.nonce.or(nonce),
        gateway: None,
        ..credential.clone()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED, UnparsedPublicKey};
    use std::sync::{Arc, Mutex};

    fn decode_json(part: &str) -> Value {
        serde_json::from_slice(&URL_SAFE_NO_PAD.decode(part).unwrap()).unwrap()
    }

    #[test]
    fn dpop_proof_verifies_with_the_public_jwk_after_a_reload() {
        let key = DpopKey::generate().unwrap();
        let stored: DpopKey = serde_json::from_str(&serde_json::to_string(&key).unwrap()).unwrap();
        let proof = stored
            .proof(
                "https://oauth2.googleapis.com/token",
                "jti-1",
                Some("n-1"),
                1_700_000_000,
            )
            .unwrap();
        let parts: Vec<&str> = proof.split('.').collect();
        let header = decode_json(parts[0]);
        assert_eq!(header["typ"], "dpop+jwt");
        assert_eq!(header["alg"], "ES256");
        let mut fields: Vec<&str> = header["jwk"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        fields.sort_unstable();
        assert_eq!(fields, ["crv", "kty", "x", "y"]);
        let payload = decode_json(parts[1]);
        assert_eq!(payload["htm"], "POST");
        assert_eq!(payload["htu"], "https://oauth2.googleapis.com/token");
        assert_eq!(payload["jti"], "jti-1");
        assert_eq!(payload["nonce"], "n-1");
        assert_eq!(payload["iat"], 1_700_000_000);
        let signature = URL_SAFE_NO_PAD.decode(parts[2]).unwrap();
        assert_eq!(signature.len(), 64, "raw R||S, not DER");
        let point = [
            &[4_u8][..],
            &URL_SAFE_NO_PAD.decode(&key.x).unwrap(),
            &URL_SAFE_NO_PAD.decode(&key.y).unwrap(),
        ]
        .concat();
        UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, point)
            .verify(format!("{}.{}", parts[0], parts[1]).as_bytes(), &signature)
            .unwrap();
    }

    #[test]
    fn authorization_url_has_pkce_state_nonce_and_the_quota_scope() {
        let pending = start_authorization(
            &OAuthConfig::default(),
            "http://127.0.0.1:4321/oauth2callback",
        )
        .unwrap();
        let url = Url::parse(&pending.authorization_url).unwrap();
        let query: std::collections::BTreeMap<_, _> = url.query_pairs().into_owned().collect();
        assert_eq!(
            query["redirect_uri"],
            "http://127.0.0.1:4321/oauth2callback"
        );
        assert_eq!(query["response_type"], "code");
        assert_eq!(query["code_challenge_method"], "S256");
        assert_eq!(query["state"], pending.state);
        assert_eq!(query["nonce"], pending.nonce);
        assert!(query["scope"].split(' ').any(|scope| scope == QUOTA_SCOPE));
    }

    #[test]
    fn pasted_url_must_carry_this_sign_ins_state() {
        let pending = start_authorization(&OAuthConfig::default(), "http://127.0.0.1:1/x").unwrap();
        let state = &pending.state;
        assert_eq!(
            callback_code(
                &pending,
                &format!("http://127.0.0.1:1/x?state={state}&code=abc")
            )
            .unwrap(),
            "abc"
        );
        assert!(
            callback_code(&pending, "http://127.0.0.1:1/x?state=other&code=abc")
                .unwrap_err()
                .to_string()
                .contains("state mismatch")
        );
        assert!(
            callback_code(
                &pending,
                &format!("http://127.0.0.1:1/x?state={state}&error=access_denied")
            )
            .unwrap_err()
            .to_string()
            .contains("canceled")
        );
    }

    #[test]
    fn id_token_must_match_issuer_audience_and_nonce() {
        let token =
            |claims: Value| format!("e30.{}.sig", URL_SAFE_NO_PAD.encode(claims.to_string()));
        let exp = now_seconds() + 3600;
        let good = token(
            json!({"iss": "https://accounts.google.com", "aud": "client", "nonce": "n", "exp": exp}),
        );
        check_id_token(Some(&good), "n", "client").unwrap();
        assert!(check_id_token(Some(&good), "other", "client").is_err());
        assert!(check_id_token(Some(&good), "n", "other").is_err());
        assert!(check_id_token(None, "n", "client").is_err());
    }

    /// Status, extra headers, and JSON body of one token endpoint answer.
    type CannedResponse = (u16, Vec<(&'static str, String)>, Value);

    /// A token endpoint that answers each request with the next canned
    /// response and records the request bodies and DPoP headers.
    async fn token_server(
        responses: Vec<CannedResponse>,
    ) -> (String, Arc<Mutex<Vec<(String, String)>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/token", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let recorded = seen.clone();
        tokio::spawn(async move {
            for (status, headers, body) in responses {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                let mut buffer = [0_u8; 8192];
                loop {
                    let read = socket.read(&mut buffer).await.unwrap();
                    request.extend_from_slice(&buffer[..read]);
                    let text = String::from_utf8_lossy(&request);
                    if let Some(end) = text.find("\r\n\r\n") {
                        let length = text[..end]
                            .lines()
                            .find_map(|line| {
                                line.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .map(|value| value.trim().parse::<usize>().unwrap())
                            })
                            .unwrap_or(0);
                        if request.len() >= end + 4 + length {
                            break;
                        }
                    }
                }
                let text = String::from_utf8_lossy(&request).to_string();
                let (head, body_text) = text.split_once("\r\n\r\n").unwrap();
                let dpop = head
                    .lines()
                    .find_map(|line| line.strip_prefix("dpop: ").or(line.strip_prefix("DPoP: ")))
                    .unwrap_or_default()
                    .to_string();
                recorded.lock().unwrap().push((body_text.to_string(), dpop));
                let body = body.to_string();
                let extra: String = headers
                    .iter()
                    .map(|(name, value)| format!("{name}: {value}\r\n"))
                    .collect();
                let response = format!(
                    "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\n{extra}content-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                socket.write_all(response.as_bytes()).await.unwrap();
            }
        });
        (url, seen)
    }

    fn signed_in(key: DpopKey) -> OAuthCredential {
        OAuthCredential {
            kind: "oauth".into(),
            access: "old".into(),
            refresh: "refresh-token".into(),
            expires: 0,
            account_id: String::new(),
            client_id: None,
            available_model_ids: None,
            dpop_key: Some(Box::new(key)),
            dpop_nonce: None,
            gateway: None,
        }
    }

    #[tokio::test]
    async fn refresh_retries_with_googles_nonce_and_keeps_it() {
        let (token_url, seen) = token_server(vec![
            (
                400,
                vec![("DPoP-Nonce", "nonce-1".into())],
                json!({"error": "use_dpop_nonce"}),
            ),
            (
                200,
                vec![],
                json!({"access_token": "new", "expires_in": 3599}),
            ),
        ])
        .await;
        let config = OAuthConfig {
            token_url,
            ..Default::default()
        };
        let credential = signed_in(DpopKey::generate().unwrap());
        let refreshed = refresh(&credential, &config).await.unwrap();
        assert_eq!(refreshed.access, "new");
        assert_eq!(refreshed.refresh, "refresh-token");
        assert_eq!(refreshed.dpop_nonce.as_deref(), Some("nonce-1"));
        assert_eq!(refreshed.dpop_key, credential.dpop_key);
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 2);
        assert!(seen[0].0.contains("grant_type=refresh_token"));
        let payload = |proof: &str| decode_json(proof.split('.').nth(1).unwrap());
        assert!(payload(&seen[0].1).get("nonce").is_none());
        assert_eq!(payload(&seen[1].1)["nonce"], "nonce-1");
    }

    #[tokio::test]
    async fn refresh_uses_googles_clock_after_invalid_dpop_proof() {
        let (token_url, seen) = token_server(vec![
            (
                400,
                vec![("Date", "Mon, 01 Jan 2024 00:00:00 GMT".into())],
                json!({"error": "invalid_dpop_proof"}),
            ),
            (200, vec![], json!({"access_token": "new"})),
        ])
        .await;
        let config = OAuthConfig {
            token_url,
            ..Default::default()
        };
        refresh(&signed_in(DpopKey::generate().unwrap()), &config)
            .await
            .unwrap();
        let seen = seen.lock().unwrap();
        let iat = decode_json(seen[1].1.split('.').nth(1).unwrap())["iat"].clone();
        assert_eq!(iat, 1_704_067_200);
    }

    #[tokio::test]
    async fn an_expired_grant_asks_to_sign_in_again() {
        let (token_url, _) =
            token_server(vec![(400, vec![], json!({"error": "invalid_grant"}))]).await;
        let config = OAuthConfig {
            token_url,
            ..Default::default()
        };
        let error = refresh(&signed_in(DpopKey::generate().unwrap()), &config)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("kiss login google-ai-ultra"));
    }

    #[tokio::test]
    async fn code_exchange_signs_the_codes_hash_and_requires_the_quota_scope() {
        let pending =
            start_authorization(&OAuthConfig::default(), "http://127.0.0.1:1/oauth2callback")
                .unwrap();
        let id_token = format!(
            "e30.{}.sig",
            URL_SAFE_NO_PAD.encode(
                json!({"iss": "accounts.google.com", "aud": OAuthConfig::default().client_id, "nonce": pending.nonce, "exp": now_seconds() + 60})
                    .to_string()
            )
        );
        let granted = json!({"access_token": "a", "refresh_token": "r", "scope": format!("openid {QUOTA_SCOPE}"), "id_token": id_token});
        let denied = json!({"access_token": "a", "refresh_token": "r", "scope": "openid", "id_token": id_token});
        let (token_url, seen) =
            token_server(vec![(200, vec![], granted), (200, vec![], denied)]).await;
        let config = OAuthConfig {
            token_url,
            ..Default::default()
        };
        let cancel = CancellationToken::new();
        let credential = exchange(&config, &pending, "the-code", &cancel)
            .await
            .unwrap();
        assert_eq!(credential.dpop_key.as_deref(), Some(&pending.dpop_key));
        let error = exchange(&config, &pending, "the-code", &cancel)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("did not grant access"));
        let seen = seen.lock().unwrap();
        let payload = decode_json(seen[0].1.split('.').nth(1).unwrap());
        assert_eq!(
            payload["jti"],
            URL_SAFE_NO_PAD.encode(Sha256::digest(b"the-code"))
        );
        assert!(seen[0].0.contains("grant_type=authorization_code"));
        assert!(seen[0].0.contains("code_verifier="));
    }
}
