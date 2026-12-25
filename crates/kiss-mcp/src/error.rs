//! Why a server could not be reached or used.
//!
//! Users and the retry rules know these texts, and each type here prints like the one that it
//! replaced, with its causes.

use crate::handshake::Lifecycle;
use crate::message::{Id, RpcError, STATELESS_VERSION};
use kiss_net::StatusCode;
use std::fmt;
use thiserror::Error;

/// How a request of ours ended without a result.
#[derive(Debug, Error)]
pub(crate) enum CallError {
    #[error("Mcp error: {0}")]
    Refused(RpcError),
    #[error("Transport send error: {0}")]
    NotSent(#[source] TransportError),
    #[error("Transport closed")]
    Closed,
    #[error("Unexpected response type")]
    UnexpectedResult,
    #[error("listing did not finish within {0} pages")]
    TooManyPages(usize),
}

/// How a connection ended before it could be used.
#[derive(Debug, Error)]
pub(crate) enum HandshakeError {
    #[error("JSON-RPC error: {0}")]
    Rejected(RpcError),
    #[error(
        "uncorrelated error response: expected id {expected}, error response carried {received}"
    )]
    Uncorrelated { expected: u64, received: Id },
    #[error("conflict initialized response id: expected {expected}, got {received}")]
    WrongId { expected: u64, received: Id },
    #[error("expect initialized result, but received: Some({0})")]
    WrongResult(String),
    #[error(
        "no compatible protocol version (client: [ProtocolVersion({STATELESS_VERSION:?})], server: [{}])",
        .0.iter().map(|version| format!("ProtocolVersion({version:?})")).collect::<Vec<_>>().join(", ")
    )]
    NoCommonVersion(Vec<String>),
    #[error("connection closed: {0} response")]
    Closed(Lifecycle),
    // The cause is a part of the text, so it is no `source`, which would show it twice.
    #[error("Send message error {cause}, when send {message}")]
    NotSent {
        cause: TransportError,
        message: &'static str,
    },
}

impl HandshakeError {
    /// Whether the server understood the message and answered with an error.
    pub fn is_rejection(&self) -> bool {
        matches!(self, Self::Rejected(_) | Self::Uncorrelated { .. })
    }

    /// The header in which an HTTP server asks for a sign-in.
    pub fn challenge(&self) -> Option<&str> {
        match self {
            Self::NotSent { cause, .. } => cause.challenge(),
            _ => None,
        }
    }
}

impl fmt::Display for Lifecycle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Initialize => "initialize",
            Self::Discover => "discover",
        })
    }
}

/// A message that did not reach the server. The transports have the names of the types of `rmcp`,
/// which kiss used before, because this text did not change with the library.
#[derive(Debug, Error)]
#[error("Transport [{transport}] error: {cause}")]
pub(crate) struct TransportError {
    pub transport: &'static str,
    #[source]
    pub cause: Cause,
}

impl TransportError {
    pub fn challenge(&self) -> Option<&str> {
        match &self.cause {
            Cause::Http(HttpError::SignIn(asked)) => Some(&asked.header),
            _ => None,
        }
    }
}

#[derive(Debug, Error)]
pub(crate) enum Cause {
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Http(#[from] HttpError),
}

/// How one HTTP exchange failed.
#[derive(Debug, Error)]
pub(crate) enum HttpError {
    #[error("Client error: {0}")]
    Client(kiss_net::Error),
    #[error("HTTP {}", .0.as_u16())]
    Status(StatusCode),
    #[error("unexpected server response: {0}")]
    Unexpected(String),
    #[error("HTTP response body exceeded the maximum size of {0} bytes")]
    TooLarge(usize),
    #[error("Unexpected content type: {0:?}")]
    ContentType(Option<String>),
    /// A 405: the server has no stream for this.
    #[error("Server does not support SSE")]
    NoStream,
    #[error("Transport channel closed")]
    Closed,
    #[error("Auth error: {0}")]
    Auth(#[from] AuthError),
    #[error("{}", if .0.status == StatusCode::UNAUTHORIZED { "Auth required" } else { "Insufficient scope" })]
    SignIn(#[source] SignInRequest),
    #[error("Header name '{0}' is reserved and conflicts with default headers")]
    ReservedHeader(&'static str),
    #[error("Session expired (HTTP 404)")]
    SessionExpired,
    #[error("Session recovery timed out; the server may have processed the POST")]
    RecoveryTimeout,
    #[error("Session re-initialization failed: {0}")]
    RecoveryRefused(RpcError),
}

/// Why kiss has no token for a request.
#[derive(Debug, Error)]
#[error("{0}")]
pub(crate) struct AuthError(pub String);

/// The server wants a sign-in (401), or another scope (403).
#[derive(Debug, Error)]
#[error("{}: {header}", if *.status == StatusCode::UNAUTHORIZED { "authorization required" } else { "insufficient scope" })]
pub(crate) struct SignInRequest {
    pub status: StatusCode,
    pub header: String,
}
