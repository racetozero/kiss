//! One exchange with a server that speaks HTTP: each message is a POST, and the answer is JSON or a
//! stream of events. What each status and content type means is the same for every message.

use crate::config::{AuthMode, ServerEntry};
use crate::error::{AuthError, HttpError, SignInRequest};
use crate::manager::expand_env;
use crate::message::{Id, Message, RpcError};
use crate::oauth::SignIn;
use anyhow::{Context as _, Result};
use kiss_net::{HeaderMap, HeaderName, HeaderValue, Method, Response, StatusCode, header};
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;

/// The largest JSON reply.
const MAX_REPLY: usize = 16 << 20;
/// How much of an error page is read and shown.
const MAX_ERROR_PAGE: usize = 64 << 10;

/// The transport itself sets these, so the settings may not.
const RESERVED: [&str; 3] = ["accept", "mcp-session-id", "last-event-id"];

/// Where the messages of one connection go, and what goes with each.
pub(crate) struct Endpoint {
    url: String,
    auth: Auth,
    /// The headers of the settings.
    pub headers: HeaderMap,
}

enum Auth {
    None,
    Token(String),
    /// The login of this KISS provider. Its token is looked up for every request, so that a refresh
    /// applies at once.
    Provider(String),
    /// A sign-in that kiss saved for this server. One request at a time reads or refreshes it,
    /// because a refresh token works only once.
    Login(Box<Mutex<SignIn>>),
}

/// A request before it is sent.
pub(crate) struct Call {
    pub method: Method,
    /// The message of a POST.
    pub message: Arc<Value>,
    pub session: Option<String>,
    pub last_event: Option<String>,
    pub headers: HeaderMap,
    /// The limit for the whole exchange, body included.
    pub limit: Option<Duration>,
}

/// How a server answered.
pub(crate) enum Reply {
    Accepted,
    Message {
        message: Message,
        session: Option<String>,
    },
    /// The answer comes as events. The stream is still open.
    Stream {
        response: Response,
        session: Option<String>,
    },
}

impl Endpoint {
    /// The endpoint in a server's settings, without a sign-in.
    pub fn new(server: &ServerEntry) -> Result<Self> {
        let url = expand_env(server.url.as_deref().context("MCP URL is missing")?);
        let mut headers = HeaderMap::new();
        for (name, value) in &server.headers {
            headers.insert(
                HeaderName::try_from(name)?,
                HeaderValue::try_from(expand_env(value))?,
            );
        }
        let auth = if let Some(provider) = server.auth_provider() {
            Auth::Provider(provider.to_string())
        } else if server.auth_mode() == Some(AuthMode::Bearer) {
            let token = server.bearer_token.as_deref().map(expand_env).or_else(|| {
                let name = server.bearer_token_env.as_ref()?;
                std::env::var(name).ok()
            });
            Auth::Token(token.context("MCP bearer token is not configured")?)
        } else {
            Auth::None
        };
        Ok(Self { url, auth, headers })
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn with_login(self, login: SignIn) -> Self {
        Self {
            auth: Auth::Login(Box::new(Mutex::new(login))),
            ..self
        }
    }

    /// The name of this transport in errors.
    pub fn transport(&self) -> &'static str {
        match self.auth {
            Auth::None | Auth::Token(_) => {
                "rmcp::transport::worker::WorkerTransport<rmcp::transport::streamable_http_client::StreamableHttpClientWorker<reqwest::async_impl::client::Client>>"
            }
            Auth::Provider(_) => {
                "rmcp::transport::worker::WorkerTransport<rmcp::transport::streamable_http_client::StreamableHttpClientWorker<kiss_mcp::provider_auth::ProviderTokenClient>>"
            }
            Auth::Login(_) => {
                "rmcp::transport::worker::WorkerTransport<rmcp::transport::streamable_http_client::StreamableHttpClientWorker<rmcp::transport::auth::AuthClient<reqwest::async_impl::client::Client>>>"
            }
        }
    }

    pub async fn send(&self, call: &Call) -> Result<Reply, HttpError> {
        let token = match &self.auth {
            Auth::None => None,
            Auth::Token(token) => Some(token.clone()),
            Auth::Provider(provider) => Some(provider_token(provider).await?),
            Auth::Login(login) => login.lock().await.token().await?,
        };
        let result = self.send_with(call, token.as_deref()).await;
        // A server may refuse a token before its time is over. A new one gets one more try.
        if let Err(HttpError::SignIn(asked)) = &result
            && asked.status == StatusCode::UNAUTHORIZED
            && let (Auth::Login(login), Some(refused)) = (&self.auth, token)
            && let Some(fresh) = login.lock().await.refresh().await?
            && fresh != refused
        {
            return self.send_with(call, Some(&fresh)).await;
        }
        result
    }

    async fn send_with(&self, call: &Call, token: Option<&str>) -> Result<Reply, HttpError> {
        if let Some(name) = RESERVED
            .into_iter()
            .find(|name| call.headers.contains_key(*name))
        {
            return Err(HttpError::ReservedHeader(name));
        }
        let mut request =
            kiss_ai::stream::http_client().request(call.method.clone(), self.url.as_str());
        if call.method != Method::DELETE {
            request = request.header(header::ACCEPT, "text/event-stream, application/json");
        }
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        for (name, value) in &call.headers {
            request = request.header(name, value);
        }
        if let Some(session) = &call.session {
            request = request.header("mcp-session-id", session);
        }
        if let Some(event) = &call.last_event {
            request = request.header("last-event-id", event);
        }
        if call.method == Method::POST {
            request = request.json(&*call.message);
        }
        if let Some(limit) = call.limit {
            request = request.timeout(limit);
        }
        let response = request.send().await.map_err(HttpError::Client)?;
        match call.method {
            Method::POST => read_post(call, response).await,
            Method::GET => read_stream(call, response).await,
            _ => {
                drain(response).await;
                Ok(Reply::Accepted)
            }
        }
    }
}

async fn provider_token(provider: &str) -> Result<String, AuthError> {
    let failed = |message: String| AuthError(format!("Internal error: {message}"));
    kiss_ai::auth::resolve_api_key_async(provider, &Default::default())
        .await
        .map_err(|error| {
            failed(format!(
                "could not get the `{provider}` login token for the MCP server: {error:#}"
            ))
        })?
        .ok_or_else(|| {
            failed(format!(
                "the MCP server uses the `{provider}` login, but you are not signed in to `{provider}`. Run /login {provider}, or kiss login {provider}"
            ))
        })
}

async fn read_post(call: &Call, response: Response) -> Result<Reply, HttpError> {
    let status = response.status();
    let content_type = text_header(&response, header::CONTENT_TYPE);
    let is_json = is_media_type(content_type.as_deref(), "application/json");
    // Only a request gets a reply that matters.
    let is_request = !call.message["method"].is_null() && !call.message["id"].is_null();
    let refusal = if let Some(asked) = sign_in_request(&response) {
        Some(asked)
    } else if status == StatusCode::NOT_FOUND && call.session.is_some() {
        Some(HttpError::SessionExpired)
    } else if status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error() && !is_json {
        Some(HttpError::Status(status))
    } else {
        None
    };
    if let Some(error) = refusal {
        drain(response).await;
        return Err(error);
    }
    if matches!(status, StatusCode::ACCEPTED | StatusCode::NO_CONTENT)
        || status.is_success() && !is_request && response.content_length() == Some(0)
    {
        drain(response).await;
        return Ok(Reply::Accepted);
    }
    if !status.is_success() {
        return read_refusal(call, response, is_json).await;
    }
    let session = response
        .headers()
        .get("mcp-session-id")
        .and_then(|id| Some(id.to_str().ok()?.to_string()));
    if is_media_type(content_type.as_deref(), "text/event-stream") {
        return Ok(Reply::Stream { response, session });
    }
    if !is_json {
        drain(response).await;
        return if is_request {
            Err(HttpError::ContentType(content_type))
        } else {
            Ok(Reply::Accepted)
        };
    }
    let body = read_whole(response).await?;
    let fault = match serde_json::from_slice(&body) {
        Ok(value) => match Message::from_value(value) {
            Some(message) => return Ok(Reply::Message { message, session }),
            None => "unrecognized JSON-RPC message".to_string(),
        },
        Err(error) => error.to_string(),
    };
    if !is_request {
        return Ok(Reply::Accepted);
    }
    let shown = String::from_utf8_lossy(&body);
    let shown = if shown.is_empty() {
        "<empty>"
    } else {
        &shown[..shown.floor_char_boundary(256)]
    };
    Err(HttpError::Unexpected(format!(
        "could not parse JSON response as ServerJsonRpcMessage: {fault}: {shown}"
    )))
}

/// Reads a reply with an error status. It can still hold a JSON-RPC error for the request.
async fn read_refusal(call: &Call, response: Response, is_json: bool) -> Result<Reply, HttpError> {
    let status = response.status();
    let is_forbidden = matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN);
    let may_be_message = is_json && !is_forbidden;
    let body = if may_be_message {
        read_whole(response).await
    } else {
        read_start(response).await
    };
    let text = match body {
        Ok(body) => String::from_utf8_lossy(&body).into_owned(),
        Err(HttpError::TooLarge(_)) if status.is_server_error() => {
            return Err(HttpError::Status(status));
        }
        Err(HttpError::Client(_)) => "<failed to read response body>".to_string(),
        Err(error) => return Err(error),
    };
    let message = serde_json::from_str(&text)
        .ok()
        .and_then(Message::from_value);
    let shown = &text[..text.floor_char_boundary(MAX_ERROR_PAGE)];
    // An older server refuses the unknown request in its own way. This counts as an answer to it.
    if status.is_client_error()
        && !is_forbidden
        && call.session.is_none()
        && call.message["method"] == "server/discover"
    {
        let error = match message {
            Some(Message::Error { error, .. }) => error,
            _ => RpcError::invalid_request(format!(
                "server/discover rejected with HTTP {status}: {shown}"
            )),
        };
        return Ok(Reply::Message {
            message: Message::Error {
                id: Id::from_value(&call.message["id"]),
                error,
            },
            session: None,
        });
    }
    match message {
        Some(message @ Message::Error { .. }) if may_be_message => Ok(Reply::Message {
            message,
            session: None,
        }),
        _ if status.is_server_error() => Err(HttpError::Status(status)),
        _ => Err(HttpError::Unexpected(format!("HTTP {status}: {shown}"))),
    }
}

async fn read_stream(call: &Call, response: Response) -> Result<Reply, HttpError> {
    let status = response.status();
    let content_type = text_header(&response, header::CONTENT_TYPE);
    let refusal = if status == StatusCode::METHOD_NOT_ALLOWED {
        HttpError::NoStream
    } else if status == StatusCode::NOT_FOUND && call.session.is_some() {
        HttpError::SessionExpired
    } else if let Some(asked) = sign_in_request(&response) {
        asked
    } else if !status.is_success() {
        HttpError::Status(status)
    } else if !is_media_type(content_type.as_deref(), "text/event-stream")
        && !is_media_type(content_type.as_deref(), "application/json")
    {
        HttpError::ContentType(content_type)
    } else {
        return Ok(Reply::Stream {
            response,
            session: None,
        });
    };
    drain(response).await;
    Err(refusal)
}

/// The sign-in that a 401 or 403 asks for.
fn sign_in_request(response: &Response) -> Option<HttpError> {
    let status = response.status();
    if !matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
        return None;
    }
    let header = response.headers().get(header::WWW_AUTHENTICATE)?;
    Some(match header.to_str() {
        Ok(header) => HttpError::SignIn(SignInRequest {
            status,
            header: header.to_string(),
        }),
        Err(_) => HttpError::Unexpected("invalid www-authenticate header value".to_string()),
    })
}

fn text_header(response: &Response, name: HeaderName) -> Option<String> {
    let value = response.headers().get(name)?;
    Some(String::from_utf8_lossy(value.as_bytes()).into_owned())
}

fn is_media_type(content_type: Option<&str>, wanted: &str) -> bool {
    content_type.is_some_and(|value| {
        let value = value.split(';').next().unwrap_or_default();
        value.trim().eq_ignore_ascii_case(wanted)
    })
}

async fn read_whole(mut response: Response) -> Result<Vec<u8>, HttpError> {
    let too_large = Err(HttpError::TooLarge(MAX_REPLY));
    if response.content_length() > Some(MAX_REPLY as u64) {
        return too_large;
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(HttpError::Client)? {
        if body.len() + chunk.len() > MAX_REPLY {
            return too_large;
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// Reads as much of an error page as is shown.
async fn read_start(mut response: Response) -> Result<Vec<u8>, HttpError> {
    let mut body = Vec::new();
    while body.len() < MAX_ERROR_PAGE
        && let Some(chunk) = response.chunk().await.map_err(HttpError::Client)?
    {
        body.extend_from_slice(&chunk);
    }
    body.truncate(MAX_ERROR_PAGE);
    Ok(body)
}

/// Reads the rest of a reply that nobody needs, so that its connection can serve the next request.
/// A rest that is long or slow is not worth the wait.
pub(crate) async fn drain(mut response: Response) {
    let rest = async {
        let mut size = 0;
        while let Ok(Some(chunk)) = response.chunk().await
            && size < 4096
        {
            size += chunk.len();
        }
    };
    let _ = tokio::time::timeout(Duration::from_millis(50), rest).await;
}
