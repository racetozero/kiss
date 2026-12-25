//! Requests before they are sent.

use crate::client::Client;
use crate::error::{Error, Kind};
use crate::response::Response;
use crate::{Result, Url};
use base64::Engine as _;
use bytes::Bytes;
use futures_core::Stream;
use http::{HeaderMap, HeaderName, HeaderValue, Method, Version, header};
use serde::Serialize;
use std::pin::Pin;
use std::time::Duration;

type Cause = Box<dyn std::error::Error + Send + Sync>;
pub(crate) type ByteStream = Pin<Box<dyn Stream<Item = Result<Bytes, Cause>> + Send + Sync>>;

/// The body of a request: nothing, bytes, or bytes that come while the request runs.
#[derive(Default)]
pub struct Body(Source);

#[derive(Default)]
enum Source {
    #[default]
    None,
    Bytes(Bytes),
    /// The stream leaves when the request starts.
    Stream(Option<ByteStream>),
}

impl Body {
    pub fn wrap_stream<S, B, E>(stream: S) -> Self
    where
        S: Stream<Item = Result<B, E>> + Send + 'static,
        B: Into<Bytes>,
        E: Into<Cause>,
    {
        Self(Source::Stream(Some(Box::pin(IntoCause(
            std::sync::Mutex::new(Box::pin(stream)),
        )))))
    }

    pub(crate) fn is_stream(&self) -> bool {
        matches!(self.0, Source::Stream(_))
    }

    pub(crate) fn bytes(&self) -> Option<Bytes> {
        match &self.0 {
            Source::Bytes(bytes) => Some(bytes.clone()),
            _ => None,
        }
    }

    pub(crate) fn take_stream(&mut self) -> Option<ByteStream> {
        match &mut self.0 {
            Source::Stream(stream) => stream.take(),
            _ => None,
        }
    }
}

/// A stream with its errors in one type. The lock is never contended; it makes the stream `Sync`,
/// as a response is.
struct IntoCause<S>(std::sync::Mutex<Pin<Box<S>>>);

impl<S, B, E> Stream for IntoCause<S>
where
    S: Stream<Item = Result<B, E>>,
    B: Into<Bytes>,
    E: Into<Cause>,
{
    type Item = Result<Bytes, Cause>;

    fn poll_next(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        let stream = self.0.get_mut().unwrap();
        stream
            .as_mut()
            .poll_next(cx)
            .map(|item| item.map(|item| item.map(Into::into).map_err(Into::into)))
    }
}

impl<T: Into<Bytes>> From<T> for Body {
    fn from(bytes: T) -> Self {
        Self(Source::Bytes(bytes.into()))
    }
}

/// A finished request, for [`Client::execute`].
pub struct Request {
    pub(crate) method: Method,
    pub(crate) url: Url,
    pub(crate) headers: HeaderMap,
    pub(crate) body: Body,
    pub(crate) timeout: Option<Duration>,
    pub(crate) version: Option<Version>,
    pub(crate) pin: Option<String>,
}

impl Request {
    pub fn method(&self) -> &Method {
        &self.method
    }

    pub fn url(&self) -> &Url {
        &self.url
    }

    pub fn headers(&self) -> &HeaderMap {
        &self.headers
    }

    pub fn timeout(&self) -> Option<Duration> {
        self.timeout
    }

    /// The version that [`RequestBuilder::version`] asks for.
    pub fn version(&self) -> Option<Version> {
        self.version
    }

    pub(crate) fn new(method: Method, url: Url) -> Self {
        Self {
            method,
            url,
            headers: HeaderMap::new(),
            body: Body::default(),
            timeout: None,
            version: None,
            pin: None,
        }
    }
}

/// A request in the making. An invalid part shows as the error of [`send`](Self::send).
#[must_use = "a request does nothing before `send`"]
pub struct RequestBuilder {
    client: Client,
    request: Result<Request>,
}

impl RequestBuilder {
    pub(crate) fn new(client: Client, request: Result<Request>) -> Self {
        Self { client, request }
    }

    fn change(mut self, change: impl FnOnce(&mut Request) -> Result<(), Cause>) -> Self {
        if let Ok(request) = &mut self.request
            && let Err(cause) = change(request)
        {
            self.request = Err(Error::new(Kind::Builder, None, cause));
        }
        self
    }

    /// Adds a header beside those with the same name.
    pub fn header<N, V>(self, name: N, value: V) -> Self
    where
        HeaderName: TryFrom<N, Error: Into<http::Error>>,
        HeaderValue: TryFrom<V, Error: Into<http::Error>>,
    {
        self.change(|request| {
            let name = HeaderName::try_from(name).map_err(Into::into)?;
            let value = HeaderValue::try_from(value).map_err(Into::into)?;
            request.headers.append(name, value);
            Ok(())
        })
    }

    /// Sets these headers in place of those with the same names.
    pub fn headers(self, headers: HeaderMap) -> Self {
        self.change(|request| {
            for name in headers.keys() {
                request.headers.remove(name);
            }
            for (name, value) in &headers {
                request.headers.append(name, value.clone());
            }
            Ok(())
        })
    }

    pub fn bearer_auth(self, token: impl std::fmt::Display) -> Self {
        self.authorization(format!("Bearer {token}"))
    }

    pub fn basic_auth(
        self,
        user: impl std::fmt::Display,
        password: Option<impl std::fmt::Display>,
    ) -> Self {
        let pair = match password {
            Some(password) => format!("{user}:{password}"),
            None => format!("{user}:"),
        };
        self.authorization(format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD.encode(pair)
        ))
    }

    fn authorization(self, value: String) -> Self {
        self.change(|request| {
            let mut value = HeaderValue::try_from(value)?;
            value.set_sensitive(true);
            request.headers.append(header::AUTHORIZATION, value);
            Ok(())
        })
    }

    pub fn body(self, body: impl Into<Body>) -> Self {
        self.change(|request| {
            request.body = body.into();
            Ok(())
        })
    }

    pub fn json<T: Serialize + ?Sized>(self, body: &T) -> Self {
        self.typed_body("application/json", || Ok(serde_json::to_vec(body)?))
    }

    pub fn form<T: Serialize + ?Sized>(self, body: &T) -> Self {
        self.typed_body("application/x-www-form-urlencoded", || {
            Ok(serde_urlencoded::to_string(body)?.into())
        })
    }

    fn typed_body(self, kind: &'static str, body: impl FnOnce() -> Result<Vec<u8>, Cause>) -> Self {
        self.change(|request| {
            request.body = body()?.into();
            request
                .headers
                .entry(header::CONTENT_TYPE)
                .or_insert(HeaderValue::from_static(kind));
            Ok(())
        })
    }

    /// Adds pairs to the query of the URL.
    pub fn query<T: Serialize + ?Sized>(self, query: &T) -> Self {
        self.change(|request| {
            let mut pairs = request.url.query_pairs_mut();
            query.serialize(serde_urlencoded::Serializer::new(&mut pairs))?;
            drop(pairs);
            if request.url.query() == Some("") {
                request.url.set_query(None);
            }
            Ok(())
        })
    }

    /// The limit for the whole exchange, body included.
    pub fn timeout(self, limit: Duration) -> Self {
        self.change(|request| {
            request.timeout = Some(limit);
            Ok(())
        })
    }

    /// With HTTP/2 the request fails before a byte of it goes out when the server speaks only
    /// HTTP/1.
    pub fn version(self, version: Version) -> Self {
        self.change(|request| {
            request.version = Some(version);
            Ok(())
        })
    }

    /// Connects to one of these addresses, which the caller has checked, and asks no name server.
    pub fn resolved(self, addresses: &[std::net::SocketAddr]) -> Self {
        self.change(|request| {
            let host = request.url.host_str().ok_or("the URL has no host")?;
            let port = request
                .url
                .port_or_known_default()
                .ok_or("the URL has no port")?;
            let mut pin = format!("{host}:{port}:");
            for (at, address) in addresses.iter().enumerate() {
                if at > 0 {
                    pin.push(',');
                }
                pin.push_str(&address.ip().to_string());
            }
            request.pin = Some(pin);
            Ok(())
        })
    }

    /// The same request again, or `None` when its body is a stream or it is invalid.
    pub fn try_clone(&self) -> Option<Self> {
        let request = self.request.as_ref().ok()?;
        if request.body.is_stream() {
            return None;
        }
        Some(Self {
            client: self.client.clone(),
            request: Ok(Request {
                method: request.method.clone(),
                url: request.url.clone(),
                headers: request.headers.clone(),
                body: request.body.bytes().map(Body::from).unwrap_or_default(),
                timeout: request.timeout,
                version: request.version,
                pin: request.pin.clone(),
            }),
        })
    }

    pub fn build(self) -> Result<Request> {
        self.request
    }

    /// Answers when the head of the reply is here. Dropping the future drops the connection.
    pub async fn send(self) -> Result<Response> {
        self.client.execute(self.request?).await
    }
}
