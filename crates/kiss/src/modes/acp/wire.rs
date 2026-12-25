//! JSON-RPC 2.0 as the Agent Client Protocol uses it: one message on each
//! line. KISS only answers, so it needs no requests of its own.

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::fmt;
use tokio::io::{AsyncWrite, AsyncWriteExt as _};
use tokio::sync::mpsc;

/// An error that a request is answered with.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Error {
    pub code: i32,
    message: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl Error {
    const fn new(code: i32, message: &'static str) -> Self {
        Self {
            code,
            message,
            data: None,
        }
    }

    pub fn invalid_request() -> Self {
        Self::new(-32600, "Invalid request")
    }

    pub fn method_not_found() -> Self {
        Self::new(-32601, "Method not found")
    }

    pub fn invalid_params(why: impl Into<Value>) -> Self {
        Self::new(-32602, "Invalid params").data(why)
    }

    pub fn internal(error: impl fmt::Display) -> Self {
        Self::new(-32603, "Internal error").data(error.to_string())
    }

    pub fn resource_not_found(uri: &str) -> Self {
        Self::new(-32002, "Resource not found").data(json!({ "uri": uri }))
    }

    pub fn data(mut self, data: impl Into<Value>) -> Self {
        self.data = Some(data.into());
        self
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message)?;
        match &self.data {
            Some(data) => write!(f, ": {data:#}"),
            None => Ok(()),
        }
    }
}

impl std::error::Error for Error {}

/// A message of the client.
#[derive(Debug, PartialEq)]
pub enum Message {
    Request {
        id: Value,
        method: String,
        params: Value,
    },
    Notification {
        method: String,
        params: Value,
    },
}

/// Reads a line. It is `None` for the answer to a request, because nobody
/// waits for one.
pub fn read(line: &str) -> Result<Option<Message>, Error> {
    let mut message = match serde_json::from_str(line) {
        Ok(Value::Object(message)) => message,
        Ok(Value::Array(_)) => {
            let why = "JSON-RPC batches are not supported; send each message individually";
            return Err(Error::invalid_request().data(why));
        }
        Ok(_) => return Err(Error::invalid_request()),
        Err(_) => return Err(Error::new(-32700, "Parse error").data(json!({ "line": line }))),
    };
    let is_answer = message.contains_key("result") || message.contains_key("error");
    if is_answer && !message.contains_key("method") {
        return Ok(None);
    }
    let is_version_2 = message.get("jsonrpc").and_then(Value::as_str) == Some("2.0");
    let id = message.remove("id");
    let is_id = match &id {
        None | Some(Value::Null | Value::String(_)) => true,
        Some(id) => id.is_i64(),
    };
    let params = message.remove("params").unwrap_or_default();
    let is_params = matches!(params, Value::Null | Value::Object(_) | Value::Array(_));
    match (message.remove("method"), id) {
        _ if is_answer || !is_version_2 || !is_id || !is_params => Err(Error::invalid_request()),
        (Some(Value::String(method)), Some(id)) => {
            Ok(Some(Message::Request { id, method, params }))
        }
        (Some(Value::String(method)), None) => Ok(Some(Message::Notification { method, params })),
        _ => Err(Error::invalid_request()),
    }
}

/// Reads the parameters of a message.
pub fn params<T: DeserializeOwned>(params: Value) -> Result<T, Error> {
    T::deserialize(&params).map_err(|error| {
        Error::invalid_params(json!({
            "error": error.to_string(),
            "json": params,
            "phase": "deserialization",
        }))
    })
}

/// The way to the client. Messages stay in order.
#[derive(Clone)]
pub struct Client(mpsc::UnboundedSender<String>);

impl Client {
    pub fn new() -> (Self, mpsc::UnboundedReceiver<String>) {
        let (sender, lines) = mpsc::unbounded_channel();
        (Self(sender), lines)
    }

    pub fn answer(&self, id: &Value, result: Result<Value, Error>) {
        #[derive(Serialize)]
        #[serde(rename_all = "lowercase")]
        enum Outcome {
            Result(Value),
            Error(Error),
        }
        #[derive(Serialize)]
        struct Answer<'a> {
            jsonrpc: &'static str,
            id: &'a Value,
            #[serde(flatten)]
            outcome: Outcome,
        }
        self.send(&Answer {
            jsonrpc: "2.0",
            id,
            outcome: result.map_or_else(Outcome::Error, Outcome::Result),
        });
    }

    pub fn notify(&self, method: &str, params: impl Serialize) {
        #[derive(Serialize)]
        struct Notification<'a, T> {
            jsonrpc: &'static str,
            method: &'a str,
            params: T,
        }
        self.send(&Notification {
            jsonrpc: "2.0",
            method,
            params,
        });
    }

    fn send(&self, message: &impl Serialize) {
        let mut line = serde_json::to_string(message).expect("messages have only text keys");
        line.push('\n');
        // The client is gone when the receiver is, and `write` reports why.
        let _ = self.0.send(line);
    }
}

/// Writes the messages until the last [`Client`] is dropped.
pub async fn write(
    mut lines: mpsc::UnboundedReceiver<String>,
    mut output: impl AsyncWrite + Unpin,
) -> std::io::Result<()> {
    while let Some(mut text) = lines.recv().await {
        while let Ok(line) = lines.try_recv() {
            text.push_str(&line);
        }
        output.write_all(text.as_bytes()).await?;
        output.flush().await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_is_a_request_a_notification_an_answer_or_wrong() {
        let request = r#"{"jsonrpc":"2.0","id":7,"method":"x","params":{"a":1}}"#;
        assert_eq!(
            read(request),
            Ok(Some(Message::Request {
                id: json!(7),
                method: "x".into(),
                params: json!({"a": 1}),
            }))
        );
        let notification = r#"{"jsonrpc":"2.0","method":"x"}"#;
        assert_eq!(
            read(notification),
            Ok(Some(Message::Notification {
                method: "x".into(),
                params: Value::Null,
            }))
        );
        for answer in [
            r#"{"jsonrpc":"2.0","id":1,"result":1}"#,
            r#"{"result":1}"#,
            r#"{"id":[],"error":{}}"#,
        ] {
            assert_eq!(read(answer), Ok(None));
        }
        for (line, code) in [
            ("", -32700),
            ("{", -32700),
            ("5", -32600),
            ("[]", -32600),
            ("{}", -32600),
            (r#"{"jsonrpc":"1.0","id":1,"method":"x"}"#, -32600),
            (r#"{"jsonrpc":"2.0","id":1.5,"method":"x"}"#, -32600),
            (r#"{"jsonrpc":"2.0","id":true,"method":"x"}"#, -32600),
            (r#"{"jsonrpc":"2.0","id":1,"method":5}"#, -32600),
            (
                r#"{"jsonrpc":"2.0","id":1,"method":"x","params":5}"#,
                -32600,
            ),
            (
                r#"{"jsonrpc":"2.0","id":1,"method":"x","result":1}"#,
                -32600,
            ),
        ] {
            assert_eq!(read(line).unwrap_err().code, code, "{line}");
        }
    }

    #[tokio::test]
    async fn messages_are_one_line_each() {
        let (client, lines) = Client::new();
        client.answer(&json!("a"), Ok(json!({"text": "one\ntwo"})));
        client.answer(&Value::Null, Err(Error::invalid_params("why")));
        client.notify("session/update", json!({}));
        drop(client);
        let mut output = Vec::new();
        write(lines, &mut output).await.unwrap();
        assert_eq!(
            String::from_utf8(output).unwrap(),
            r#"{"jsonrpc":"2.0","id":"a","result":{"text":"one\ntwo"}}
{"jsonrpc":"2.0","id":null,"error":{"code":-32602,"message":"Invalid params","data":"why"}}
{"jsonrpc":"2.0","method":"session/update","params":{}}
"#
        );
    }
}
