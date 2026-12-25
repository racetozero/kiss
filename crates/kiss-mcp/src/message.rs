//! JSON-RPC messages, as they go to servers and as they come back.
//!
//! The members, their order, and the name of the client are those that kiss has always sent, so a
//! server sees no change.

use serde_json::{Map, Value, json};
use std::fmt;

/// The version that `initialize` offers: the newest one that has this request.
pub(crate) const LEGACY_VERSION: &str = "2025-11-25";
/// The version without sessions and without `initialize`. Versions are dates, so they compare as text.
pub(crate) const STATELESS_VERSION: &str = "2026-07-28";

const INVALID_REQUEST: i32 = -32600;
const METHOD_NOT_FOUND: i32 = -32601;
const INVALID_PARAMS: i32 = -32602;
pub(crate) const INTERNAL_ERROR: i32 = -32603;
pub(crate) const UNSUPPORTED_VERSION: i32 = -32022;

/// An error that a server answered with.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RpcError {
    pub code: i32,
    pub message: String,
    /// Rare, and larger than all the rest.
    pub data: Option<Box<Value>>,
}

impl RpcError {
    pub fn new(code: i32, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }

    pub fn invalid_request(message: impl Into<String>) -> Self {
        Self::new(INVALID_REQUEST, message)
    }

    fn from_value(value: &Value) -> Option<Self> {
        Some(Self {
            code: value.get("code")?.as_i64()?.try_into().ok()?,
            message: value.get("message")?.as_str()?.to_string(),
            data: value
                .get("data")
                .filter(|data| !data.is_null())
                .cloned()
                .map(Box::new),
        })
    }
}

impl fmt::Display for RpcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)?;
        match &self.data {
            Some(data) => write!(f, "({data})"),
            None => Ok(()),
        }
    }
}

/// The id of a request, which its response repeats.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Id {
    Number(i64),
    Text(String),
}

impl Id {
    pub fn from_value(value: &Value) -> Option<Self> {
        match value {
            Value::String(text) => Some(Self::Text(text.clone())),
            Value::Number(number) => number
                .as_i64()
                .or_else(|| {
                    let whole = number.as_f64()?;
                    // Up to here an `f64` holds every whole number.
                    (whole.fract() == 0.0 && whole.abs() < 9_007_199_254_740_992.0)
                        .then_some(whole as i64)
                })
                .map(Self::Number),
            _ => None,
        }
    }

    /// The number of one of our requests. A text that holds a number counts, as some servers answer
    /// so.
    pub fn own(&self) -> Option<u64> {
        match self {
            Self::Number(number) => (*number).try_into().ok(),
            Self::Text(text) => text.parse().ok(),
        }
    }
}

impl fmt::Display for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Number(number) => number.fmt(f),
            Self::Text(text) => text.fmt(f),
        }
    }
}

impl From<Id> for Value {
    fn from(id: Id) -> Self {
        match id {
            Id::Number(number) => number.into(),
            Id::Text(text) => text.into(),
        }
    }
}

/// A message from a server.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Message {
    Request {
        id: Id,
        method: String,
        params: Value,
    },
    Notification {
        method: String,
        params: Value,
    },
    Response {
        id: Id,
        result: Value,
    },
    Error {
        id: Option<Id>,
        error: RpcError,
    },
}

/// What a line of a server's output is.
#[derive(Debug, PartialEq)]
pub(crate) enum Line {
    Message(Message),
    /// Not JSON, or a notification of another protocol.
    Noise,
    /// JSON that is not a message.
    Invalid,
}

impl Message {
    pub fn from_value(mut value: Value) -> Option<Self> {
        if value.get("jsonrpc")?.as_str()? != "2.0" {
            return None;
        }
        let members = value.as_object_mut()?;
        let id = members.get("id").map(Id::from_value);
        match (
            members.remove("method"),
            members.remove("result"),
            members.remove("error"),
        ) {
            (Some(Value::String(method)), None, None) => {
                let params = members.remove("params").unwrap_or_default();
                if !is_object_or_null(&params)
                    || params
                        .get("_meta")
                        .is_some_and(|meta| !is_object_or_null(meta))
                {
                    return None;
                }
                Some(match id {
                    None => Self::Notification { method, params },
                    Some(id) => Self::Request {
                        id: id?,
                        method,
                        params,
                    },
                })
            }
            (None, Some(result), None) => Some(Self::Response { id: id??, result }),
            (None, None, Some(error)) => {
                let id = match members.get("id") {
                    None | Some(Value::Null) => None,
                    Some(_) => Some(id??),
                };
                let error = RpcError::from_value(&error)?;
                Some(Self::Error { id, error })
            }
            _ => None,
        }
    }

    pub fn read_line(line: &[u8]) -> Line {
        let line = line.strip_prefix(b"\xef\xbb\xbf").unwrap_or(line);
        let Ok(value) = serde_json::from_slice::<Value>(line) else {
            return Line::Noise;
        };
        // A tool server may share its output with a language server, whose notices are no fault.
        let is_foreign = value
            .get("method")
            .and_then(Value::as_str)
            .is_some_and(|method| {
                let known = is_notification(method);
                (value.get("id").is_none() && !known && !is_request(method))
                    || (method.starts_with("notifications/") && !known)
            });
        match Self::from_value(value) {
            Some(message) => Line::Message(message),
            None if is_foreign => Line::Noise,
            None => Line::Invalid,
        }
    }
}

fn is_object_or_null(value: &Value) -> bool {
    value.is_object() || value.is_null()
}

fn is_request(method: &str) -> bool {
    matches!(
        method,
        "initialize"
            | "ping"
            | "server/discover"
            | "prompts/get"
            | "prompts/list"
            | "resources/list"
            | "resources/read"
            | "resources/subscribe"
            | "resources/unsubscribe"
            | "resources/templates/list"
            | "subscriptions/listen"
            | "tools/call"
            | "tools/list"
            | "completion/complete"
            | "elicitation/create"
            | "logging/setLevel"
            | "roots/list"
            | "sampling/createMessage"
    )
}

fn is_notification(method: &str) -> bool {
    matches!(
        method,
        "notifications/cancelled"
            | "notifications/initialized"
            | "notifications/message"
            | "notifications/progress"
            | "notifications/prompts/list_changed"
            | "notifications/resources/list_changed"
            | "notifications/resources/updated"
            | "notifications/roots/list_changed"
            | "notifications/subscriptions/acknowledged"
            | "notifications/tools/list_changed"
    )
}

/// The name under which servers have always known kiss. It is that of the library that spoke for it.
fn client_info() -> Value {
    json!({"name": "rmcp", "version": "3.12.1"})
}

/// What `initialize` says once for a connection, a version without it says in every request.
fn client_meta(version: &str) -> Map<String, Value> {
    [
        (
            "io.modelcontextprotocol/protocolVersion".to_string(),
            version.into(),
        ),
        (
            "io.modelcontextprotocol/clientInfo".to_string(),
            client_info(),
        ),
        (
            "io.modelcontextprotocol/clientCapabilities".to_string(),
            json!({}),
        ),
    ]
    .into_iter()
    .collect()
}

pub(crate) fn initialize(id: u64) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "initialize",
        "params": {
            "protocolVersion": LEGACY_VERSION,
            "capabilities": {},
            "clientInfo": client_info(),
        },
    })
}

pub(crate) fn initialized() -> Value {
    json!({"jsonrpc": "2.0", "method": "notifications/initialized"})
}

pub(crate) fn discover(id: u64) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "server/discover",
        "params": {"_meta": client_meta(STATELESS_VERSION)},
    })
}

/// `version` is named by each request when the connection has no `initialize`.
pub(crate) fn request(
    id: u64,
    progress_token: u64,
    method: &str,
    params: Map<String, Value>,
    version: Option<&str>,
) -> Value {
    let mut meta = version.map(client_meta).unwrap_or_default();
    meta.insert("progressToken".into(), progress_token.into());
    let mut all = Map::from_iter([("_meta".to_string(), Value::Object(meta))]);
    all.extend(params);
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": all})
}

/// Tells the server that nobody waits for the reply to `id` any more.
pub(crate) fn cancelled(id: u64) -> Value {
    json!({
        "jsonrpc": "2.0",
        "method": "notifications/cancelled",
        "params": {"requestId": id, "reason": "request abandoned by the caller"},
    })
}

/// The answer to something that is not a message, with its id when that was readable.
pub(crate) fn invalid_request(id: Option<Id>) -> Value {
    refusal(id, INVALID_REQUEST, "Invalid request")
}

fn refusal(id: Option<Id>, code: i32, message: &str) -> Value {
    let error = json!({"code": code, "message": message});
    match id {
        Some(id) => json!({"jsonrpc": "2.0", "id": Value::from(id), "error": error}),
        None => json!({"jsonrpc": "2.0", "error": error}),
    }
}

/// The answer to a request of the server. kiss has no roots and asks its user nothing for a server.
/// `unrelated` means that a server of the stateless version asks outside a request of ours, which
/// its rules forbid.
pub(crate) fn answer(id: Id, method: &str, params: &Value, unrelated: bool) -> Value {
    let elicits = method == "elicitation/create" && is_elicitation(params);
    if unrelated && (elicits || matches!(method, "roots/list" | "sampling/createMessage")) {
        return refusal(
            Some(id),
            INVALID_PARAMS,
            "SEP-2260: server-to-client requests must be associated with an in-flight client request",
        );
    }
    let result = match method {
        "ping" => json!({}),
        "roots/list" => json!({"roots": []}),
        _ if elicits => json!({"action": "decline"}),
        _ => return refusal(Some(id), METHOD_NOT_FOUND, method),
    };
    json!({"jsonrpc": "2.0", "id": Value::from(id), "result": result})
}

/// Whether the parameters are those of a question to the user.
fn is_elicitation(params: &Value) -> bool {
    params["message"].is_string()
        && if params["mode"] == "url" {
            params["url"].is_string()
        } else {
            params["requestedSchema"]["type"] == "object"
                && params["requestedSchema"]["properties"].is_object()
        }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_is_a_message_or_noise_or_a_fault() {
        let read = |line: &str| Message::read_line(line.as_bytes());
        assert_eq!(read("Starting up..."), Line::Noise);
        assert_eq!(read("5"), Line::Invalid);
        assert_eq!(read(r#"{"jsonrpc":"2.0"}"#), Line::Invalid);
        assert_eq!(
            read(r#"{"jsonrpc":"1.0","method":"window/logMessage"}"#),
            Line::Noise
        );
        assert_eq!(
            read("\u{feff}{\"jsonrpc\":\"2.0\",\"id\":\"7\",\"result\":{}}"),
            Line::Message(Message::Response {
                id: Id::Text("7".into()),
                result: json!({}),
            })
        );
        assert_eq!(
            read(r#"{"jsonrpc":"2.0","id":null,"error":{"code":-1,"message":"no","data":[1]}}"#),
            Line::Message(Message::Error {
                id: None,
                error: RpcError {
                    data: Some(Box::new(json!([1]))),
                    ..RpcError::new(-1, "no")
                },
            })
        );
    }

    #[test]
    fn an_id_is_read_as_the_number_of_our_request() {
        let own = |value: Value| Id::from_value(&value).and_then(|id| id.own());
        assert_eq!(own(json!(3)), Some(3));
        assert_eq!(own(json!(3.0)), Some(3));
        assert_eq!(own(json!("3")), Some(3));
        assert_eq!(own(json!(-3)), None);
        assert_eq!(own(json!(3.5)), None);
        assert_eq!(own(json!([3])), None);
    }

    #[test]
    fn requests_of_a_server_get_an_answer_without_the_user() {
        let ask = |method: &str, params: Value, unrelated: bool| {
            let mut answer = answer(Id::Number(1), method, &params, unrelated);
            answer["result"].take().to_string() + &answer["error"]["code"].to_string()
        };
        let question =
            json!({"message": "m", "requestedSchema": {"type": "object", "properties": {}}});
        assert_eq!(ask("ping", Value::Null, true), "{}null");
        assert_eq!(ask("roots/list", Value::Null, false), r#"{"roots":[]}null"#);
        assert_eq!(ask("roots/list", Value::Null, true), "null-32602");
        assert_eq!(
            ask("elicitation/create", question, false),
            r#"{"action":"decline"}null"#
        );
        assert_eq!(ask("elicitation/create", json!({}), false), "null-32601");
    }
}
