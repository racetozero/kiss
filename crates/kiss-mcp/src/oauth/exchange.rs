//! The requests of a sign-in. Every address that they reach is checked, also after a redirect.

use super::addresses;
use anyhow::{Result, anyhow, bail};
use kiss_net::{Client, ClientBuilder, HeaderMap, Method, StatusCode, header};
use std::sync::LazyLock;
use std::time::Duration;
use url::Url;

const LIMIT: Duration = Duration::from_secs(30);
const MAX_BODY: usize = 1 << 20;
pub(super) const MAX_REDIRECTS: usize = 10;

/// It follows no redirects, because each address needs its check.
static CLIENT: LazyLock<Client> = LazyLock::new(|| {
    settings()
        .build()
        .expect("the settings of the client are valid")
});

fn settings() -> ClientBuilder {
    kiss_net::client().redirect(kiss_net::redirect::Policy::none())
}

pub(super) struct Reply {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
}

/// Sends one request for the server at `base` and reads the whole reply.
pub(super) async fn send(
    base: &Url,
    method: Method,
    url: &Url,
    headers: HeaderMap,
    body: Option<String>,
) -> Result<Reply> {
    let addresses = addresses::check(base, url, kiss_net::uses_proxy(url)).await?;
    // The connection goes to an address that passed the check, and asks no name server again.
    let client = match (addresses, url.host_str()) {
        (Some(addresses), Some(host)) => settings().resolve_to_addrs(host, &addresses).build()?,
        _ => CLIENT.clone(),
    };
    let mut request = client
        .request(method, url.clone())
        .headers(headers)
        .timeout(LIMIT);
    if let Some(body) = body {
        request = request.body(body);
    }
    let mut response = request.send().await?;
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if body.len() + chunk.len() > MAX_BODY {
            bail!("OAuth HTTP response body exceeds {MAX_BODY} bytes")
        }
        body.extend_from_slice(&chunk);
    }
    Ok(Reply {
        status: response.status(),
        headers: response.headers().clone(),
        body,
    })
}

/// Sends a POST and follows its redirects.
pub(super) async fn post_following(
    base: &Url,
    url: &Url,
    mut headers: HeaderMap,
    body: String,
) -> Result<Reply> {
    let (mut method, mut url, mut body) = (Method::POST, url.clone(), Some(body));
    for _ in 0..=MAX_REDIRECTS {
        let reply = send(base, method.clone(), &url, headers.clone(), body.clone()).await?;
        let keeps_method = match reply.status.as_u16() {
            301..=303 => false,
            307 | 308 => true,
            _ => return Ok(reply),
        };
        let Some(next) = reply.location(&url).and_then(Result::ok) else {
            return Ok(reply);
        };
        if !keeps_method {
            method = Method::GET;
            headers.remove(header::CONTENT_TYPE);
            body = None;
        }
        url = next;
    }
    Err(anyhow!("OAuth request exceeded {MAX_REDIRECTS} redirects")
        .context(format!("error following redirect for url ({url})")))
}

impl Reply {
    /// Where a redirect leads that came from `url`.
    pub fn location(&self, url: &Url) -> Option<Result<Url>> {
        let location = self.headers.get(header::LOCATION)?.to_str().ok()?;
        Some(url.join(location).map_err(Into::into))
    }
}
