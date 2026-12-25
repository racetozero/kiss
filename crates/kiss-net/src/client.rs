//! Clients and their idle connections.

use crate::curl::{Start, Transfer};
use crate::error::{Error, Kind};
use crate::request::{Body, Request, RequestBuilder};
use crate::response::{Exchange, Response};
use crate::roots::roots;
use crate::route::Route;
use crate::wait::Driver;
use crate::{Result, Url};
use http::{HeaderMap, HeaderValue, Method, StatusCode, Version, header};
use std::ffi::CString;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A URL, or a text that should be one.
pub trait IntoUrl {
    fn into_url(self) -> Result<Url, url::ParseError>;
}

impl IntoUrl for Url {
    fn into_url(self) -> Result<Url, url::ParseError> {
        Ok(self)
    }
}

impl IntoUrl for &str {
    fn into_url(self) -> Result<Url, url::ParseError> {
        Url::parse(self)
    }
}

impl IntoUrl for &String {
    fn into_url(self) -> Result<Url, url::ParseError> {
        Url::parse(self)
    }
}

impl IntoUrl for String {
    fn into_url(self) -> Result<Url, url::ParseError> {
        Url::parse(&self)
    }
}

/// Shares its idle connections with its clones.
#[derive(Clone)]
pub struct Client(Arc<Inner>);

struct Inner {
    settings: ClientBuilder,
    route: Route,
    idle: Mutex<Vec<Idle>>,
}

struct Idle {
    key: String,
    since: Instant,
    transfer: Transfer,
}

#[derive(Clone)]
pub struct ClientBuilder {
    connect_timeout: Option<Duration>,
    timeout: Option<Duration>,
    idle_timeout: Duration,
    redirects: usize,
    http1_only: bool,
    user_agent: Option<HeaderValue>,
}

impl ClientBuilder {
    pub fn connect_timeout(mut self, limit: Duration) -> Self {
        self.connect_timeout = Some(limit);
        self
    }

    /// The limit for a whole exchange, body included.
    pub fn timeout(mut self, limit: Duration) -> Self {
        self.timeout = Some(limit);
        self
    }

    pub fn pool_idle_timeout(mut self, limit: Duration) -> Self {
        self.idle_timeout = limit;
        self
    }

    /// How many redirects to follow, ten without this. With zero the redirect is the reply.
    pub fn redirects(mut self, limit: usize) -> Self {
        self.redirects = limit;
        self
    }

    pub fn http1_only(mut self) -> Self {
        self.http1_only = true;
        self
    }

    pub fn user_agent(mut self, value: &'static str) -> Self {
        self.user_agent = Some(HeaderValue::from_static(value));
        self
    }

    pub fn build(self) -> Client {
        Client(Arc::new(Inner {
            settings: self,
            route: Route::from_env(),
            idle: Mutex::default(),
        }))
    }
}

impl Default for Client {
    fn default() -> Self {
        Self::builder().build()
    }
}

impl Client {
    pub fn builder() -> ClientBuilder {
        ClientBuilder {
            connect_timeout: None,
            timeout: None,
            idle_timeout: Duration::from_secs(90),
            redirects: 10,
            http1_only: false,
            user_agent: None,
        }
    }

    /// An invalid URL shows as the error of [`send`](RequestBuilder::send).
    pub fn request(&self, method: Method, url: impl IntoUrl) -> RequestBuilder {
        let request = url
            .into_url()
            .map_err(|error| Error::new(Kind::Builder, None, error))
            .map(|url| Request::new(method, url));
        RequestBuilder::new(self.clone(), request)
    }

    pub fn get(&self, url: impl IntoUrl) -> RequestBuilder {
        self.request(Method::GET, url)
    }

    pub fn head(&self, url: impl IntoUrl) -> RequestBuilder {
        self.request(Method::HEAD, url)
    }

    pub fn post(&self, url: impl IntoUrl) -> RequestBuilder {
        self.request(Method::POST, url)
    }

    pub fn put(&self, url: impl IntoUrl) -> RequestBuilder {
        self.request(Method::PUT, url)
    }

    pub fn delete(&self, url: impl IntoUrl) -> RequestBuilder {
        self.request(Method::DELETE, url)
    }

    /// Opens a connection to the origin of `url`, unless one waits already, so that the next request
    /// skips the handshakes. A failure is not reported: the request will meet it again.
    pub async fn warm(&self, mut url: Url) {
        url.set_path("/");
        url.set_query(None);
        let known = connection_key(&url, None, self.0.settings.http1_only);
        if self
            .0
            .idle
            .lock()
            .unwrap()
            .iter()
            .any(|idle| idle.key == known)
        {
            return;
        }
        let mut request = Request::new(Method::HEAD, url);
        request.timeout = Some(Duration::from_secs(10));
        if let Ok(response) = self.send_once(&mut request).await {
            // Reading to the end gives the connection back.
            let _ = response.bytes().await;
        }
    }

    /// Whether a proxy serves `url`. Then the proxy looks up its host, not this computer.
    pub fn uses_proxy(&self, url: &Url) -> bool {
        !self.0.route.proxy_for(url).is_empty()
    }

    /// Sends a request, follows its redirects, and answers when the head of the reply is here.
    pub async fn execute(&self, mut request: Request) -> Result<Response> {
        let mut hops = 0;
        loop {
            let response = self.send_once(&mut request).await?;
            let status = response.status();
            let location = response.headers().get(header::LOCATION);
            let redirects = self.0.settings.redirects;
            let (Some(location), true) = (location, redirects > 0 && is_redirect(status)) else {
                return Ok(response);
            };
            let next = std::str::from_utf8(location.as_bytes())
                .ok()
                .and_then(|location| request.url.join(location).ok());
            let Some(next) = next.filter(|next| matches!(next.scheme(), "http" | "https")) else {
                return Ok(response);
            };
            if hops == redirects {
                return Err(Error::new(
                    Kind::Redirect,
                    Some(&next),
                    "too many redirects",
                ));
            }
            hops += 1;
            let to_get = match status {
                StatusCode::SEE_OTHER => request.method != Method::HEAD,
                StatusCode::MOVED_PERMANENTLY | StatusCode::FOUND => request.method == Method::POST,
                _ => false,
            };
            if to_get {
                request.method = Method::GET;
                request.body = Body::default();
                for name in [
                    header::CONTENT_TYPE,
                    header::CONTENT_LENGTH,
                    header::CONTENT_ENCODING,
                    header::TRANSFER_ENCODING,
                ] {
                    request.headers.remove(name);
                }
            } else if request.body.is_stream() {
                return Ok(response); // its bytes are gone
            }
            if next.origin() != request.url.origin() {
                for name in [
                    header::AUTHORIZATION,
                    header::COOKIE,
                    header::PROXY_AUTHORIZATION,
                    header::WWW_AUTHENTICATE,
                ] {
                    request.headers.remove(name);
                }
            }
            if let Some(referer) = referer(&request.url, &next) {
                request.headers.insert(header::REFERER, referer);
            }
            request.url = next;
        }
    }

    async fn send_once(&self, request: &mut Request) -> Result<Response> {
        let settings = &self.0.settings;
        let upgrades = request.headers.contains_key(header::UPGRADE);
        let http1 = settings.http1_only || upgrades;
        let mut url = request.url.clone();
        url.set_fragment(None);
        let key = connection_key(&url, request.pin.as_deref(), http1);
        let mut transfer = match self.take_idle(&key).filter(|_| !upgrades) {
            Some(transfer) => transfer,
            None => Transfer::new().ok_or_else(|| {
                Error::new(
                    Kind::Request,
                    Some(&url),
                    "libcurl did not load. Restore /usr/lib/libcurl.4.dylib, which is a part of macOS",
                )
            })?,
        };
        let refused = |text: &'static str| Error::new(Kind::Builder, Some(&request.url), text);
        let pin = request.pin.as_deref().map(CString::new).transpose();
        let pin = pin.map_err(|_| refused("the pinned address has a zero byte"))?;
        let proxy = CString::new(self.0.route.proxy_for(&url));
        let proxy = proxy.map_err(|_| refused("the proxy has a zero byte"))?;
        if let Some(agent) = &settings.user_agent {
            request
                .headers
                .entry(header::USER_AGENT)
                .or_insert_with(|| agent.clone());
        }
        let streams_body = request.body.is_stream();
        let accepted = transfer.start(Start {
            url: &CString::new(url.as_str()).map_err(|_| refused("the URL has a zero byte"))?,
            method: &CString::new(request.method.as_str()).expect("a method is a token"),
            headers: &if upgrades {
                Vec::new()
            } else {
                header_lines(
                    &request.headers,
                    streams_body || request.body.bytes().is_some(),
                )
            },
            proxy: &proxy,
            roots: roots(),
            pin: pin.as_deref(),
            body: request.body.bytes(),
            streams_body,
            http1,
            http2_only: request.version == Some(Version::HTTP_2),
            connect_only: upgrades,
            connect_timeout: settings.connect_timeout,
            timeout: request.timeout.or(settings.timeout).filter(|_| !upgrades),
        });
        if !accepted {
            return Err(refused("libcurl refused the URL, the method or a header"));
        }
        let exchange = Exchange::new(Driver::new(transfer), url, request.body.take_stream());
        if upgrades {
            return exchange.upgrade(request).await;
        }
        exchange.head(self.clone(), key).await
    }

    /// A connection for `key` that is still fresh. The stale ones close here.
    fn take_idle(&self, key: &str) -> Option<Transfer> {
        let mut idle = self.0.idle.lock().unwrap();
        idle.retain(|idle| idle.since.elapsed() < self.0.settings.idle_timeout);
        let at = idle.iter().rposition(|idle| idle.key == key)?;
        Some(idle.swap_remove(at).transfer)
    }

    pub(crate) fn keep_idle(&self, key: String, transfer: Transfer) {
        self.0.idle.lock().unwrap().push(Idle {
            key,
            since: Instant::now(),
            transfer,
        });
    }
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client").finish_non_exhaustive()
    }
}

/// A connection that agreed on HTTP/2 must not serve a request that wants HTTP/1, and one that went to
/// an address nobody checked must not serve a pinned request.
fn connection_key(url: &Url, pin: Option<&str>, http1: bool) -> String {
    format!(
        "{} {} {http1}",
        url.origin().ascii_serialization(),
        pin.unwrap_or_default()
    )
}

/// Where a redirect to `next` comes from. A page behind TLS is not named to one without it.
fn referer(from: &Url, next: &Url) -> Option<HeaderValue> {
    if from.scheme() == "https" && next.scheme() == "http" {
        return None;
    }
    let mut from = from.clone();
    let _ = from.set_username("");
    let _ = from.set_password(None);
    from.set_fragment(None);
    HeaderValue::from_str(from.as_str()).ok()
}

fn is_redirect(status: StatusCode) -> bool {
    matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308)
}

/// The lines for curl. It adds `Accept` and `Host` itself. An `Expect` header would delay a large
/// body by a second, and a body without a type is a form for curl, but has no type for reqwest.
fn header_lines(headers: &HeaderMap, has_body: bool) -> Vec<CString> {
    let mut lines = vec![c"Expect:".to_owned()];
    if has_body && !headers.contains_key(header::CONTENT_TYPE) {
        lines.push(c"Content-Type:".to_owned());
    }
    for (name, value) in headers {
        let mut line = name.as_str().as_bytes().to_vec();
        // curl drops a header without a value, unless a semicolon ends its name.
        if value.is_empty() {
            line.push(b';');
        } else {
            line.extend_from_slice(b": ");
            line.extend_from_slice(value.as_bytes());
        }
        lines.push(CString::new(line).expect("a header value has no zero byte"));
    }
    lines
}
