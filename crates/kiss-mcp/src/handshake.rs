//! The first exchange of a connection, without input or output: a transport sends what a
//! [`Handshake`] says and hands over each message that arrives.

use crate::error::HandshakeError;
use crate::message::{self, Message, STATELESS_VERSION, UNSUPPORTED_VERSION};
use crate::results::{self, ResultKind};
use serde_json::Value;

/// Servers of earlier versions expect `initialize` first, and some stop answering after a request
/// that they do not know. The stateless version begins with `server/discover` instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Lifecycle {
    Initialize,
    Discover,
}

impl Lifecycle {
    /// The message that begins it, as errors name it.
    pub fn request_name(self) -> &'static str {
        match self {
            Self::Initialize => "initialize request",
            Self::Discover => "discover request",
        }
    }
}

pub(crate) struct Handshake {
    lifecycle: Lifecycle,
    /// The id of the request whose answer decides.
    id: u64,
}

pub(crate) enum Step {
    /// The message does not matter.
    Wait,
    Send(Value),
    /// Both sides agreed. `last` goes out before the first request.
    Done {
        agreement: Agreement,
        last: Option<Value>,
    },
}

/// What a handshake decided for its connection.
#[derive(Debug, Clone)]
pub(crate) struct Agreement {
    pub version: String,
    /// The first id that no request used yet.
    pub next_id: u64,
}

impl Agreement {
    /// Whether the server speaks a version without sessions, in which each request says what
    /// `initialize` said.
    pub fn is_stateless(&self) -> bool {
        self.version.as_str() >= STATELESS_VERSION
    }
}

impl Handshake {
    pub fn new(lifecycle: Lifecycle) -> Self {
        Self { lifecycle, id: 0 }
    }

    /// The request that begins the handshake.
    pub fn hello(&self) -> Value {
        match self.lifecycle {
            Lifecycle::Initialize => message::initialize(self.id),
            Lifecycle::Discover => message::discover(self.id),
        }
    }

    pub fn next(&mut self, message: Message) -> Result<Step, HandshakeError> {
        match message {
            Message::Request { id, method, .. }
                if method == "ping" && self.lifecycle == Lifecycle::Initialize =>
            {
                Ok(Step::Send(message::answer(id, "ping", &Value::Null, false)))
            }
            Message::Request { .. } | Message::Notification { .. } => Ok(Step::Wait),
            Message::Response { id, .. } if id.own() != Some(self.id) => {
                Err(HandshakeError::WrongId {
                    expected: self.id,
                    received: id,
                })
            }
            Message::Response { result, .. } => self.agree(result),
            Message::Error {
                id: Some(id),
                error: _,
            } if id.own() != Some(self.id) => Err(HandshakeError::Uncorrelated {
                expected: self.id,
                received: id,
            }),
            Message::Error { error, .. }
                if self.lifecycle == Lifecycle::Discover && error.code == UNSUPPORTED_VERSION =>
            {
                let versions = versions(error.data.as_ref().and_then(|data| data.get("supported")));
                // The server may not have known the first message. It names our version, so ask
                // once more.
                if self.id > 0 || !versions.iter().any(|version| version == STATELESS_VERSION) {
                    return Err(HandshakeError::NoCommonVersion(versions));
                }
                self.id += 1;
                Ok(Step::Send(self.hello()))
            }
            Message::Error { error, .. } => Err(HandshakeError::Rejected(error)),
        }
    }

    fn agree(&self, result: Value) -> Result<Step, HandshakeError> {
        let (kind, result) = results::read(result);
        let done = |version: &str, last| {
            Ok(Step::Done {
                agreement: Agreement {
                    version: version.to_string(),
                    next_id: self.id + 1,
                },
                last,
            })
        };
        match (self.lifecycle, kind) {
            (Lifecycle::Initialize, ResultKind::Initialization) => done(
                result["protocolVersion"].as_str().unwrap_or_default(),
                Some(message::initialized()),
            ),
            (Lifecycle::Discover, ResultKind::Discovery) => {
                let versions = versions(result.get("supportedVersions"));
                if !versions.iter().any(|version| version == STATELESS_VERSION) {
                    return Err(HandshakeError::NoCommonVersion(versions));
                }
                done(STATELESS_VERSION, None)
            }
            _ => Err(HandshakeError::WrongResult(match kind {
                ResultKind::Empty => "EmptyResult(EmptyObject)".to_string(),
                ResultKind::Custom => format!("CustomResult(CustomResult({result:?}))"),
                _ => format!("another result: {result}"),
            })),
        }
    }
}

/// A list of versions, or nothing when it is not a list of texts.
fn versions(list: Option<&Value>) -> Vec<String> {
    list.and_then(Value::as_array)
        .and_then(|items| {
            items
                .iter()
                .map(|item| item.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::{Id, RpcError};
    use serde_json::json;

    fn refused(code: i32, data: Value) -> Message {
        Message::Error {
            id: Some(Id::Number(0)),
            error: RpcError {
                data: Some(Box::new(data)),
                ..RpcError::new(code, "no")
            },
        }
    }

    #[test]
    fn a_server_that_names_our_version_is_asked_once_more() {
        let mut handshake = Handshake::new(Lifecycle::Discover);
        let refusal = refused(
            UNSUPPORTED_VERSION,
            json!({"supported": ["2025-11-25", STATELESS_VERSION]}),
        );
        let Ok(Step::Send(second)) = handshake.next(refusal.clone()) else {
            panic!("the handshake should go on");
        };
        assert_eq!(second["id"], 1);
        assert!(matches!(
            handshake.next(refusal),
            Err(HandshakeError::Uncorrelated { expected: 1, .. })
        ));
    }

    #[test]
    fn failures_say_what_the_server_answered() {
        let text = |lifecycle, message| match Handshake::new(lifecycle).next(message) {
            Err(error) => error.to_string(),
            Ok(_) => "no error".to_string(),
        };
        let answered = |result: Value| Message::Response {
            id: Id::Number(0),
            result,
        };
        assert_eq!(
            text(Lifecycle::Initialize, refused(-1, json!(["x"]))),
            r#"JSON-RPC error: -1: no(["x"])"#
        );
        assert_eq!(
            text(Lifecycle::Initialize, answered(json!({"a": [1, null]}))),
            r#"expect initialized result, but received: Some(CustomResult(CustomResult(Object {"a": Array [Number(1), Null]})))"#
        );
        assert_eq!(
            text(
                Lifecycle::Discover,
                refused(UNSUPPORTED_VERSION, json!({"supported": ["1"]}))
            ),
            r#"no compatible protocol version (client: [ProtocolVersion("2026-07-28")], server: [ProtocolVersion("1")])"#
        );
        assert_eq!(
            text(
                Lifecycle::Initialize,
                Message::Response {
                    id: Id::Text("x".into()),
                    result: json!({}),
                }
            ),
            "conflict initialized response id: expected 0, got x"
        );
    }
}
