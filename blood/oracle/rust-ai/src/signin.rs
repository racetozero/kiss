//! The sign-in flows, the refreshes and the import of other agents' logins.

use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED, UnparsedPublicKey};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use kiss_ai::auth::{self, OAuthCredential, external};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;

type Seen = Arc<Mutex<Vec<String>>>;

fn millis() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64
}

/// A login whose end, when it is near, is the seconds from now to the nearest ten.
fn login_text(login: &OAuthCredential) -> String {
    let mut value = serde_json::to_value(login).unwrap();
    let left = login.expires.saturating_sub(millis());
    if left < 3_000_000_000 {
        value["expires"] = json!((left as f64 / 10_000.0).round() as i64 * 10);
    }
    value.to_string()
}

fn param(url: &str, name: &str) -> String {
    let url = url::Url::parse(url).unwrap();
    url.query_pairs().find(|(key, _)| key == name).map(|(_, value)| value.into_owned()).unwrap_or_default()
}

/// Opens each page of the callback server in turn, as a browser does.
async fn visit(url: String, visits: Vec<String>, seen: Seen) {
    let back = [param(&url, "redirect_uri"), param(&url, "callback_url")].concat();
    let back = url::Url::parse(&back).unwrap();
    for target in visits {
        let target = target.replace("$PATH", back.path()).replace("$STATE", &param(&url, "state"));
        let Ok(mut socket) = TcpStream::connect(("127.0.0.1", back.port().unwrap())).await else { return };
        let _ = socket.write_all(format!("GET {target} HTTP/1.1\r\nHost: x\r\n\r\n").as_bytes()).await;
        let mut page = String::new();
        let _ = socket.read_to_string(&mut page).await;
        seen.lock().unwrap().push(format!("page {}", serde_json::to_string(&page).unwrap()));
    }
}

fn free_port() -> u16 {
    std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap().local_addr().unwrap().port()
}

async fn run(case: Value) -> String {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let seen: Seen = Default::default();
    let cancel = CancellationToken::new();
    let login: OAuthCredential = serde_json::from_value(case["login"].clone()).unwrap();
    let input = case["input"].as_str().unwrap_or_default();
    let timeout = Duration::from_millis(case["timeout"].as_u64().unwrap_or(3000));
    let mut replies = case["replies"].as_array().unwrap().clone();
    let show = |url: &str| {
        seen.lock().unwrap().push(format!("show {url}"));
        let visits = case["visits"].as_array().into_iter().flatten().map(|v| v.as_str().unwrap().to_string()).collect();
        tokio::spawn(visit(url.to_string(), visits, seen.clone()));
    };
    let google = auth::google_ai_ultra::OAuthConfig { token_url: format!("{base}/token"), timeout, ..Default::default() };
    let google_login = auth::google_ai_ultra::start_authorization(&google, "http://127.0.0.1:1/oauth2callback").unwrap();
    if case["flow"] == "google.finish" {
        // Only the sign-in knows the nonce that the ID token must have.
        let claims = case["claims"].as_str().unwrap().replace("$NONCE", &param(&google_login.authorization_url, "nonce")).replace("$SOON", &(millis() / 1000 + 600).to_string());
        let token = format!("e30.{}.sig", URL_SAFE_NO_PAD.encode(claims));
        for step in replies.iter_mut().flat_map(|reply| reply.as_array_mut().unwrap()) {
            if let Some(text) = step.as_str() {
                let body = text.replace("$IDTOKEN", &token);
                let (head, body) = body.split_once("\r\n\r\n").unwrap();
                *step = json!(format!("{head}\r\nContent-Length: {}\r\n\r\n{body}", body.len()));
            }
        }
    }
    let requests: Seen = Default::default();
    let kept = requests.clone();
    let server = tokio::spawn(async move { crate::serve_into(&listener, &replies, &|text| kept.lock().unwrap().push(text)).await });
    let anthropic = auth::anthropic::OAuthConfig {
        token_url: format!("{base}/token"), redirect_uri: "http://localhost:0/callback".into(), callback_host: "127.0.0.1".into(), timeout, ..Default::default()
    };
    let codex = auth::openai_codex::OAuthConfig {
        auth_base_url: format!("{base}/"), browser_redirect_uri: format!("http://localhost:{}/auth/callback", free_port()), device_timeout: timeout,
        minimum_poll_interval: Duration::from_millis(10), ..Default::default()
    };
    let chatgpt = auth::openai_codex::OAuthConfig {
        auth_base_url: base.clone(), browser_redirect_uri: codex.browser_redirect_uri.clone(), device_timeout: timeout,
        ..auth::openai_codex::OAuthConfig::chatgpt(case["device"].as_str().map(str::to_string))
    };
    let kimi = auth::kimi_coding::OAuthConfig { oauth_host: format!("{base}/") };
    let meta = auth::meta::OAuthConfig { device_url: format!("{base}/device"), token_url: format!("{base}/token"), mint_url: format!("{base}/mint") };
    let xai = auth::xai::OAuthConfig { device_url: format!("{base}/device"), token_url: format!("{base}/token") };
    let radius = auth::radius::OAuthConfig { gateway: format!("{base}/"), callback_host: "127.0.0.1".into(), callback_port: free_port(), timeout };
    let openrouter = auth::openrouter::OAuthConfig { token_url: format!("{base}/keys"), callback_host: "127.0.0.1".into(), timeout, ..Default::default() };
    let cursor = auth::cursor::OAuthConfig {
        poll_url: format!("{base}/poll"), refresh_url: format!("{base}/refresh"), poll_interval: Duration::from_millis(10), timeout, ..Default::default()
    };
    let result = async {
        // Every device login shows its code the same way.
        macro_rules! device {
            ($module:ident, $config:expr, $start:ident, $finish:ident) => {{
                let device = auth::$module::$start($config, &cancel).await?;
                seen.lock().unwrap().push(format!(
                    "device {} {} {} {} {}",
                    device.device_code, device.user_code, device.verification_uri, device.interval.as_millis(), device.expires_in.as_millis()
                ));
                auth::$module::$finish($config, &device, &cancel).await
            }};
        }
        match case["flow"].as_str().unwrap() {
            "anthropic.refresh" => auth::anthropic::refresh(&login, &anthropic).await,
            "anthropic.finish" => {
                let pending = auth::anthropic::start_authorization(&anthropic)?;
                let input = input.replace("$STATE", &param(&pending.authorization_url, "state"));
                auth::anthropic::finish_authorization(&anthropic, &pending, &input, &cancel).await
            }
            "anthropic.browser" => auth::anthropic::login_browser(&anthropic, &cancel, show).await,
            "codex.refresh" => auth::openai_codex::refresh(&login, &codex).await,
            "codex.browser" => auth::openai_codex::login_browser(&codex, &cancel, show).await,
            "chatgpt.refresh" => auth::openai_codex::refresh(&login, &chatgpt).await,
            "chatgpt.browser" => auth::openai_codex::login_browser(&chatgpt, &cancel, show).await,
            "codex.device" => {
                let device = auth::openai_codex::start_device_authorization(&codex, &cancel).await?;
                seen.lock().unwrap().push(format!("device {} {} {} {}", device.device_auth_id, device.user_code, device.verification_uri, device.interval.as_millis()));
                auth::openai_codex::finish_device_authorization(&codex, &device, &cancel).await
            }
            "kimi.refresh" => auth::kimi_coding::refresh(&login, &kimi).await,
            "kimi.device" => device!(kimi_coding, &kimi, start, finish),
            "meta.refresh" => auth::meta::refresh(&login, &meta).await,
            "meta.device" => device!(meta, &meta, start, finish),
            "xai.refresh" => auth::xai::refresh(&login, &xai).await,
            "xai.device" => device!(xai, &xai, start, finish),
            "radius.refresh" => auth::radius::refresh(&login, &radius).await,
            "radius.device" => device!(radius, &radius, start_device, finish_device),
            "radius.browser" => auth::radius::login_browser(&radius, &cancel, show).await,
            "openrouter.finish" => {
                let pending = auth::openrouter::start_authorization(&openrouter, "http://127.0.0.1:1/x")?;
                auth::openrouter::finish_authorization(&openrouter, &pending, input, &cancel).await
            }
            "openrouter.browser" => auth::openrouter::login_browser(&openrouter, &cancel, show).await,
            "cursor.refresh" => auth::cursor::refresh(&login, &cursor).await,
            "cursor.browser" => auth::cursor::login_browser(&cursor, &cancel, |url| seen.lock().unwrap().push(format!("show {url}"))).await,
            "google.refresh" => auth::google_ai_ultra::refresh(&login, &google).await,
            "google.finish" => {
                let input = input.replace("$STATE", &param(&google_login.authorization_url, "state"));
                auth::google_ai_ultra::finish_authorization(&google, &google_login, &input, &cancel).await
            }
            "google.browser" => auth::google_ai_ultra::login_browser(&google, &cancel, show).await,
            other => panic!("unknown flow {other}"),
        }
    }
    .await;
    // The page of the last visit can still be on its way.
    tokio::time::sleep(Duration::from_millis(60)).await;
    server.abort();
    let mut lines = seen.lock().unwrap().clone();
    lines.append(&mut requests.lock().unwrap());
    lines.push(match result {
        Ok(login) => format!("login {}", login_text(&login).replace(&base, "SERVER")),
        Err(error) => format!("error {error}").replace(&base, "SERVER"),
    });
    lines.join("\n")
}

/// Runs the cases together, because a device login waits for seconds, and prints them in order.
pub async fn signins(path: &str) {
    let text = std::fs::read_to_string(path).unwrap();
    let cases: Vec<Value> = text.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    let mut number = 0;
    for group in cases.chunks(24) {
        let tasks: Vec<_> = group.iter().map(|case| tokio::spawn(run(case.clone()))).collect();
        for (case, task) in group.iter().zip(tasks) {
            println!("# {number} {}\n{}", case["flow"].as_str().unwrap(), task.await.unwrap());
            number += 1;
        }
    }
}

/// Checks the signature of every DPoP proof in the output of either program.
pub fn proofs(path: &str) {
    let mut good = 0;
    for proof in std::fs::read_to_string(path).unwrap().lines().filter_map(|line| line.strip_prefix("> dpop: ")) {
        let parts: Vec<&str> = proof.split('.').collect();
        let header: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[0]).unwrap()).unwrap();
        let mut point = vec![4];
        for name in ["x", "y"] {
            point.extend(URL_SAFE_NO_PAD.decode(header["jwk"][name].as_str().unwrap()).unwrap());
        }
        UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, point)
            .verify(format!("{}.{}", parts[0], parts[1]).as_bytes(), &URL_SAFE_NO_PAD.decode(parts[2]).unwrap())
            .unwrap_or_else(|_| panic!("a wrong signature: {proof}"));
        good += 1;
    }
    println!("{good} valid proofs");
}

fn auth_file(home: &str) -> String {
    std::fs::read_to_string(format!("{home}/.kiss/agent/auth.json")).unwrap_or_else(|_| "no file".into())
}

/// Lists and imports the logins of other agents in each directory below `path`.
pub fn externals(path: &str) {
    let mut roots: Vec<_> = std::fs::read_dir(path).unwrap().map(|entry| entry.unwrap().path()).collect();
    roots.sort();
    let home = std::env::var("HOME").unwrap();
    let saved = format!("{home}/.kiss/agent/auth.json");
    for root in roots {
        let shown = |text: String| text.replace(root.to_str().unwrap(), "~");
        println!("# {}", root.file_name().unwrap().display());
        let sources = external::discover_at(&root);
        for source in &sources {
            let _ = std::fs::remove_file(&saved);
            println!("{}", shown(format!("{} | {} | {} | {:?} | {}", source.id, source.application, source.provider, source.kind, source.location)));
            match external::import(source) {
                Ok(()) => println!("{}", auth_file(&home)),
                Err(error) => println!("{}", shown(format!("error {error}"))),
            }
        }
        let _ = std::fs::remove_file(&saved);
        for provider in ["anthropic", "openai-codex", "openrouter", "together", "zai", "nobody"] {
            println!("{provider} {}", external::auto_import_unique_from_sources(provider, &sources).map_or_else(|error| shown(format!("error {error}")), |name| format!("{name:?}")));
        }
        println!("{}", auth_file(&home));
    }
}

/// Resolves the credential of `provider` twice and shows the credential file after it.
pub async fn credential(provider: &str) {
    for _ in 0..2 {
        match auth::resolve_credential_async(provider, &Default::default()).await {
            Ok(found) => println!("{found:?}"),
            Err(error) => println!("error {error}"),
        }
    }
    println!("{}", auth_file(&std::env::var("HOME").unwrap()));
}

/// One flow that goes to a fixed host.
pub async fn hosted(path: &str) {
    let case: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let cancel = CancellationToken::new();
    let copilot = auth::github_copilot::OAuthConfig { domain: case["domain"].as_str().unwrap_or("github.com").into() };
    let shown = match case["flow"].as_str().unwrap() {
        "copilot.refresh" => {
            let login: OAuthCredential = serde_json::from_value(case["login"].clone()).unwrap();
            auth::github_copilot::refresh(&login, &copilot).await.map(|login| login_text(&login))
        }
        "copilot.device" => async {
            let device = auth::github_copilot::start(&copilot, &cancel).await?;
            println!("device {} {} {}", device.device_code, device.user_code, device.verification_uri);
            auth::github_copilot::finish(&copilot, &device, &cancel).await.map(|login| login_text(&login))
        }
        .await,
        "compact" => {
            use kiss_ai::api::openai_compaction::{build_remote_compaction_details, compact};
            let model: kiss_ai::Model = serde_json::from_value(case["model"].clone()).unwrap();
            let context = kiss_ai::Context {
                system_prompt: case["system"].as_str().map(str::to_string),
                messages: serde_json::from_value(case["messages"].clone()).unwrap(),
                ..Default::default()
            };
            let options = crate::options(&case["options"]);
            compact(&model, &context, &options).await.map(|result| build_remote_compaction_details(&model, &result).to_string())
        }
        other => panic!("unknown flow {other}"),
    };
    match shown {
        Ok(text) => println!("{text}"),
        Err(error) => println!("error {error}"),
    }
}
