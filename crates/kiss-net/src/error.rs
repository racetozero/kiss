//! Why a request failed, in the words of reqwest and hyper, which the retry rules and users know.

use crate::curl::Transfer;
use http::StatusCode;
use std::fmt;
use url::Url;

type Cause = Box<dyn std::error::Error + Send + Sync>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Builder,
    Connect,
    Timeout,
    Request,
    Redirect,
    Status(StatusCode),
    Body,
    Decode,
    Upgrade,
}

/// The text never holds a header or a body.
pub struct Error(Box<Inner>);

struct Inner {
    kind: Kind,
    url: Option<Url>,
    cause: Option<Cause>,
    timeout: bool,
}

impl Error {
    pub(crate) fn new(kind: Kind, url: Option<&Url>, cause: impl Into<Cause>) -> Self {
        Self(Box::new(Inner {
            kind,
            url: url.cloned(),
            cause: Some(cause.into()),
            timeout: kind == Kind::Timeout,
        }))
    }

    pub(crate) fn status_of(status: StatusCode, url: &Url) -> Self {
        Self(Box::new(Inner {
            kind: Kind::Status(status),
            url: Some(url.clone()),
            cause: None,
            timeout: false,
        }))
    }

    /// The failure that curl ended with.
    pub(crate) fn of_transfer(transfer: &Transfer, url: &Url, after_head: bool) -> Self {
        let code = transfer.result().unwrap_or(0);
        let text = transfer.error_text();
        let system = || match transfer.os_error() {
            0 => text.clone(),
            number => std::io::Error::from_raw_os_error(number).to_string(),
        };
        let (kind, cause) = match code {
            // curl says "Resolving", "Connection" or "SSL connection" while there is no connection.
            28 if !text.starts_with("Operation") => {
                (Kind::Connect, "operation timed out".to_owned())
            }
            28 => (Kind::Timeout, "operation timed out".to_owned()),
            5 | 6 => (
                Kind::Connect,
                format!("client error (Connect): dns error: {text}"),
            ),
            7 => (
                Kind::Connect,
                format!("client error (Connect): tcp connect error: {}", system()),
            ),
            35 | 60 | 77 | 97 => (Kind::Connect, format!("client error (Connect): {text}")),
            18 if after_head => (
                Kind::Body,
                "error reading a body from connection: end of file before message length reached"
                    .to_owned(),
            ),
            56 if after_head => (
                Kind::Body,
                format!("error reading a body from connection: {text}"),
            ),
            _ if after_head => (Kind::Body, text),
            52 => (
                Kind::Request,
                "client error (SendRequest): connection closed before message completed".to_owned(),
            ),
            55 | 56 => (
                Kind::Request,
                format!("client error (SendRequest): connection error: {}", system()),
            ),
            _ => (Kind::Request, format!("client error (SendRequest): {text}")),
        };
        let kind = if after_head { Kind::Body } else { kind };
        let mut error = Self::new(kind, Some(url), cause);
        error.0.timeout = code == 28;
        error
    }

    pub fn is_timeout(&self) -> bool {
        self.0.timeout
    }

    /// Whether there never was a connection. A timeout on the way to one counts too.
    pub fn is_connect(&self) -> bool {
        self.0.kind == Kind::Connect
    }

    /// The status that [`error_for_status`](crate::Response::error_for_status) refused.
    pub fn status(&self) -> Option<StatusCode> {
        match self.0.kind {
            Kind::Status(status) => Some(status),
            _ => None,
        }
    }

    pub fn url(&self) -> Option<&Url> {
        self.0.url.as_ref()
    }

    pub fn without_url(mut self) -> Self {
        self.0.url = None;
        self
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0.kind {
            Kind::Builder => f.write_str("builder error")?,
            Kind::Connect | Kind::Timeout | Kind::Request => {
                f.write_str("error sending request")?
            }
            Kind::Redirect => f.write_str("error following redirect")?,
            Kind::Body | Kind::Decode => f.write_str("error decoding response body")?,
            Kind::Upgrade => f.write_str("error upgrading connection")?,
            Kind::Status(status) => {
                let side = if status.is_client_error() {
                    "client"
                } else {
                    "server"
                };
                write!(f, "HTTP status {side} error ({status})")?;
            }
        }
        match &self.0.url {
            Some(url) => write!(f, " for url ({url})"),
            None => Ok(()),
        }
    }
}

impl fmt::Debug for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Error")
            .field("kind", &self.0.kind)
            .field("url", &self.0.url.as_ref().map(Url::as_str))
            .field("source", &self.0.cause)
            .finish()
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.0.cause.as_deref().map(|cause| cause as _)
    }
}
