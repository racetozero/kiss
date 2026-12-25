//! Replies, and the connection while a reply comes in.

use crate::client::Client;
use crate::curl::Transfer;
use crate::error::{Error, Kind};
use crate::request::{ByteStream, Request};
use crate::wait::{Driver, ready_now, register};
use crate::{Result, Url};
use bytes::Bytes;
use futures_core::Stream;
use http::{HeaderMap, HeaderName, HeaderValue, StatusCode, Version, header};
use std::future::poll_fn;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll, ready};
use tokio::io::unix::AsyncFd;
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _, ReadBuf};

/// A request that runs.
pub(crate) struct Exchange {
    driver: Driver,
    url: Url,
    upload: Option<ByteStream>,
}

impl Exchange {
    pub fn new(driver: Driver, url: Url, upload: Option<ByteStream>) -> Self {
        Self {
            driver,
            url,
            upload,
        }
    }

    fn poll_turn(&mut self, cx: &mut Context<'_>) -> Poll<Result<()>> {
        while let Some(upload) = &mut self.upload {
            match upload.as_mut().poll_next(cx) {
                Poll::Ready(Some(Ok(bytes))) => self.driver.transfer().upload(&bytes),
                Poll::Ready(None) => {
                    self.upload = None;
                    self.driver.transfer().finish_upload();
                }
                Poll::Ready(Some(Err(cause))) => {
                    return Poll::Ready(Err(Error::new(Kind::Request, Some(&self.url), cause)));
                }
                Poll::Pending => break,
            }
        }
        self.driver
            .poll_turn(cx)
            .map_err(|cause| Error::new(Kind::Request, Some(&self.url), cause))
    }

    /// Waits for the head of the reply. The client gets the connection back after the body.
    pub async fn head(mut self, client: Client, key: String) -> Result<Response> {
        // The head is complete when the body starts or the exchange ends.
        poll_fn(|cx| {
            loop {
                let transfer = self.driver.transfer();
                if transfer.has_body() || transfer.result().is_some() {
                    return Poll::Ready(Ok(()));
                }
                ready!(self.poll_turn(cx))?;
            }
        })
        .await?;
        let transfer = self.driver.transfer();
        // A failure after the head belongs to the read that meets it.
        if transfer.head().is_empty() {
            return Err(Error::of_transfer(transfer, &self.url, false));
        }
        let status = StatusCode::from_u16(transfer.status()).unwrap_or_default();
        let version = if transfer.is_http2() {
            Version::HTTP_2
        } else {
            Version::HTTP_11
        };
        let headers = parse_head(transfer.head());
        Ok(Response {
            status,
            version,
            headers,
            url: self.url.clone(),
            source: Source::Exchange {
                exchange: Some(Box::new(self)),
                client,
                key,
            },
        })
    }

    /// The next bytes of the body, or `None` at its end.
    fn poll_chunk(&mut self, cx: &mut Context<'_>) -> Poll<Option<Result<Bytes>>> {
        loop {
            let transfer = self.driver.transfer();
            if transfer.has_body() {
                return Poll::Ready(Some(Ok(transfer.take_body().into())));
            }
            match transfer.result() {
                Some(0) => return Poll::Ready(None),
                Some(_) => {
                    return Poll::Ready(Some(Err(Error::of_transfer(transfer, &self.url, true))));
                }
                None => {}
            }
            if let Err(error) = ready!(self.poll_turn(cx)) {
                return Poll::Ready(Some(Err(error)));
            }
        }
    }

    /// Opens a raw connection and asks on it for another protocol. The connection never serves
    /// a second request.
    pub async fn upgrade(mut self, request: &Request) -> Result<Response> {
        poll_fn(|cx| {
            while self.driver.transfer().result().is_none() {
                ready!(self.poll_turn(cx))?;
            }
            Poll::Ready(Ok(()))
        })
        .await?;
        if self.driver.transfer().result() != Some(0) {
            return Err(Error::of_transfer(self.driver.transfer(), &self.url, false));
        }
        let url = self.url;
        let failed = |cause: io::Error| Error::new(Kind::Request, Some(&url), cause);
        let mut raw = Upgraded::new(self.driver.into_raw()).map_err(failed)?;
        let mut head = format!("{} {}", request.method, url.path());
        if let Some(query) = url.query() {
            head.push('?');
            head.push_str(query);
        }
        head.push_str(" HTTP/1.1\r\n");
        if !request.headers.contains_key(header::HOST) {
            head.push_str("host: ");
            head.push_str(url.host_str().unwrap_or_default());
            if let Some(port) = url.port() {
                head.push_str(&format!(":{port}"));
            }
            head.push_str("\r\n");
        }
        let mut head = head.into_bytes();
        for (name, value) in &request.headers {
            head.extend_from_slice(name.as_str().as_bytes());
            head.extend_from_slice(b": ");
            head.extend_from_slice(value.as_bytes());
            head.extend_from_slice(b"\r\n");
        }
        head.extend_from_slice(b"\r\n");
        raw.write_all(&head).await.map_err(failed)?;
        let mut reply = Vec::new();
        let end = loop {
            if let Some(end) = reply.windows(4).position(|end| end == b"\r\n\r\n") {
                break end + 4;
            }
            if reply.len() > 64 * 1024 {
                return Err(failed(io::Error::other(
                    "the head of the reply is too long",
                )));
            }
            if raw.read_buf(&mut reply).await.map_err(failed)? == 0 {
                return Err(failed(io::Error::other(
                    "client error (SendRequest): connection closed before message completed",
                )));
            }
        };
        raw.early = Bytes::copy_from_slice(&reply[end..]);
        reply.truncate(end);
        let status = std::str::from_utf8(&reply)
            .ok()
            .and_then(|head| head.split(' ').nth(1)?.parse::<u16>().ok())
            .and_then(|status| StatusCode::from_u16(status).ok())
            .ok_or_else(|| failed(io::Error::other("the reply is not HTTP")))?;
        Ok(Response {
            status,
            version: Version::HTTP_11,
            headers: parse_head(&reply),
            url,
            source: Source::Raw(Box::new(raw)),
        })
    }
}

fn parse_head(head: &[u8]) -> HeaderMap {
    let mut headers = HeaderMap::new();
    for line in head.split(|byte| *byte == b'\n').skip(1) {
        let line = line.trim_ascii();
        if let Some(colon) = line.iter().position(|byte| *byte == b':')
            && let Ok(name) = HeaderName::from_bytes(line[..colon].trim_ascii())
            && let Ok(value) = HeaderValue::from_bytes(line[colon + 1..].trim_ascii())
        {
            headers.append(name, value);
        }
    }
    headers
}

/// The head of a reply, with the body still to come.
pub struct Response {
    status: StatusCode,
    version: Version,
    headers: HeaderMap,
    url: Url,
    source: Source,
}

enum Source {
    Exchange {
        /// Gone after the end of the body.
        exchange: Option<Box<Exchange>>,
        client: Client,
        key: String,
    },
    Raw(Box<Upgraded>),
}

impl Response {
    pub fn status(&self) -> StatusCode {
        self.status
    }

    pub fn version(&self) -> Version {
        self.version
    }

    pub fn headers(&self) -> &HeaderMap {
        &self.headers
    }

    /// The URL that answered, after redirects.
    pub fn url(&self) -> &Url {
        &self.url
    }

    pub fn content_length(&self) -> Option<u64> {
        self.headers
            .get(header::CONTENT_LENGTH)?
            .to_str()
            .ok()?
            .parse()
            .ok()
    }

    pub fn error_for_status(self) -> Result<Self> {
        self.error_for_status_ref()?;
        Ok(self)
    }

    pub fn error_for_status_ref(&self) -> Result<&Self> {
        if self.status.is_client_error() || self.status.is_server_error() {
            return Err(Error::status_of(self.status, &self.url));
        }
        Ok(self)
    }

    fn poll_chunk(&mut self, cx: &mut Context<'_>) -> Poll<Option<Result<Bytes>>> {
        let Source::Exchange {
            exchange,
            client,
            key,
        } = &mut self.source
        else {
            return Poll::Ready(None);
        };
        let Some(running) = exchange else {
            return Poll::Ready(None);
        };
        let chunk = ready!(running.poll_chunk(cx));
        match &chunk {
            Some(Ok(_)) => {}
            // The connection can serve the next request.
            None => {
                let transfer = exchange.take().expect("it ran").driver.into_transfer();
                client.keep_idle(std::mem::take(key), transfer);
            }
            Some(Err(_)) => *exchange = None,
        }
        Poll::Ready(chunk)
    }

    /// The next bytes of the body as they arrive, or `None` at its end.
    pub async fn chunk(&mut self) -> Result<Option<Bytes>> {
        poll_fn(|cx| self.poll_chunk(cx)).await.transpose()
    }

    pub fn bytes_stream(self) -> impl Stream<Item = Result<Bytes>> + Send + Unpin + 'static {
        Chunks(self)
    }

    pub async fn bytes(mut self) -> Result<Bytes> {
        if let Source::Raw(raw) = &mut self.source {
            return raw.short_body(&self.headers).await;
        }
        let Some(first) = self.chunk().await? else {
            return Ok(Bytes::new());
        };
        let Some(second) = self.chunk().await? else {
            return Ok(first);
        };
        let mut all = Vec::from(first);
        all.extend_from_slice(&second);
        while let Some(chunk) = self.chunk().await? {
            all.extend_from_slice(&chunk);
        }
        Ok(all.into())
    }

    pub async fn text(self) -> Result<String> {
        let bytes = self.bytes().await?;
        let text = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
        Ok(String::from_utf8_lossy(text).into_owned())
    }

    pub async fn json<T: serde::de::DeserializeOwned>(self) -> Result<T> {
        let url = self.url.clone();
        let bytes = self.bytes().await?;
        serde_json::from_slice(&bytes).map_err(|error| Error::new(Kind::Decode, Some(&url), error))
    }

    /// The raw connection after a reply `101 Switching Protocols` to a request with an `Upgrade`
    /// header.
    pub async fn upgrade(self) -> Result<Upgraded> {
        match self.source {
            Source::Raw(raw) if self.status == StatusCode::SWITCHING_PROTOCOLS => Ok(*raw),
            _ => Err(Error::new(
                Kind::Upgrade,
                Some(&self.url),
                "the server did not switch protocols",
            )),
        }
    }
}

impl std::fmt::Debug for Response {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Response")
            .field("url", &self.url.as_str())
            .field("status", &self.status)
            .finish_non_exhaustive()
    }
}

struct Chunks(Response);

impl Stream for Chunks {
    type Item = Result<Bytes>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.0.poll_chunk(cx)
    }
}

/// A connection that speaks another protocol than HTTP now. TLS stays with curl.
pub struct Upgraded {
    io: AsyncFd<std::os::fd::OwnedFd>,
    transfer: Transfer,
    /// What came with the head of the reply.
    early: Bytes,
}

impl Upgraded {
    fn new(transfer: Transfer) -> io::Result<Self> {
        Ok(Self {
            io: register(transfer.active_socket())?,
            transfer,
            early: Bytes::new(),
        })
    }

    /// The body of a refused upgrade, so that the caller can say why.
    async fn short_body(&mut self, headers: &HeaderMap) -> Result<Bytes> {
        const LIMIT: usize = 64 * 1024;
        let length = headers
            .get(header::CONTENT_LENGTH)
            .and_then(|length| length.to_str().ok()?.parse::<usize>().ok())
            .map_or(LIMIT, |length| length.min(LIMIT));
        let mut body = std::mem::take(&mut self.early).to_vec();
        while body.len() < length && matches!(self.read_buf(&mut body).await, Ok(1..)) {}
        body.truncate(length);
        Ok(body.into())
    }
}

impl AsyncRead for Upgraded {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        into: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if !this.early.is_empty() {
            let count = this.early.len().min(into.remaining());
            into.put_slice(&this.early.split_to(count));
            return Poll::Ready(Ok(()));
        }
        loop {
            // TLS may hold bytes that the socket does not report, so read before waiting.
            if let Some(count) = this.transfer.receive(into.initialize_unfilled()) {
                into.advance(count.map_err(io::Error::other)?);
                return Poll::Ready(Ok(()));
            }
            let mut guard = ready!(this.io.poll_read_ready(cx))?;
            if ready_now(&this.io) & crate::curl::READ == 0 {
                guard.clear_ready();
            }
        }
    }
}

impl AsyncWrite for Upgraded {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        loop {
            if let Some(count) = this.transfer.send(bytes) {
                return Poll::Ready(count.map_err(io::Error::other));
            }
            let mut guard = ready!(this.io.poll_write_ready(cx))?;
            if ready_now(&this.io) & crate::curl::WRITE == 0 {
                guard.clear_ready();
            }
        }
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    /// The connection closes with the value.
    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}
