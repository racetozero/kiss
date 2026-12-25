//! Compares how the ACP server reads what an editor sends with the crate agent-client-protocol,
//! which defines the right answer: the kind of each line, the parameters of each request, and the
//! errors with their texts.

use crate::acp::{schema, wire};
use crate::headers::Random;
use agent_client_protocol::v1::schema as v1;
use agent_client_protocol::{RawJsonRpcMessage, TransportFrame};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};
use std::fmt::Debug;

/// A value of any type, mostly a wrong one.
fn any(random: &mut Random) -> Value {
    match random.below(14) {
        0 => Value::Null,
        1 => json!(true),
        2 => json!(5),
        3 => json!(-1.5),
        4 => json!(u64::MAX),
        5 => json!([]),
        6 => json!({}),
        7 => json!([1, "a"]),
        8 => json!({"a": 1}),
        9 => json!(""),
        10 => json!("boolean"),
        _ => json!("text"),
    }
}

/// An object with some members, of which some are wrong, missing or unknown.
fn object(random: &mut Random, members: Vec<(&str, Value)>) -> Value {
    if random.below(40) == 0 {
        return any(random);
    }
    if random.below(40) == 0 {
        let count = random.below(members.len() + 3);
        let values = members.into_iter().map(|(_, value)| value);
        return values.chain((0..3).map(|n| json!(n))).take(count).collect();
    }
    let mut object = Map::new();
    let start = random.below(members.len());
    for at in 0..members.len() {
        let (key, value) = &members[(at + start) % members.len()];
        match random.below(24) {
            0 => {}
            1 => _ = object.insert((*key).to_owned(), any(random)),
            _ => _ = object.insert((*key).to_owned(), value.clone()),
        }
    }
    for key in ["_meta", "extra", "annotations"] {
        if random.below(12) == 0 {
            object.insert(key.to_owned(), any(random));
        }
    }
    object.into()
}

fn list(random: &mut Random, item: fn(&mut Random) -> Value) -> Value {
    (0..random.below(3)).map(|_| item(random)).collect()
}

fn text(random: &mut Random) -> Value {
    json!(random.pick(&["", "a", "/a/b", "é\n", "kiss:5"]))
}

fn named(random: &mut Random) -> Value {
    let members = vec![("name", text(random)), ("value", text(random))];
    object(random, members)
}

fn server(random: &mut Random) -> Value {
    let kind = json!(random.pick(&["http", "sse", "stdio", "stdio", "warp"]));
    let mut members = vec![("name", text(random))];
    if random.below(2) == 0 {
        members.push(("type", kind));
        members.push(("url", text(random)));
        members.push(("headers", list(random, named)));
    }
    if random.below(2) == 0 {
        members.push(("command", text(random)));
        members.push(("args", list(random, text)));
        members.push(("env", list(random, named)));
    }
    object(random, members)
}

fn resource(random: &mut Random) -> Value {
    let mut members = vec![("uri", text(random)), ("mimeType", text(random))];
    members.push((random.pick(&["text", "text", "blob"]), text(random)));
    object(random, members)
}

fn block(random: &mut Random) -> Value {
    let kinds = ["text", "text", "image", "audio", "resource_link", "resource", "video"];
    let kind = random.pick(&kinds);
    let mut members = vec![("type", json!(kind))];
    match kind {
        "image" | "audio" => {
            members.push(("data", text(random)));
            members.push(("mimeType", text(random)));
        }
        "resource_link" => {
            members.push(("name", text(random)));
            members.push(("uri", text(random)));
        }
        "resource" => members.push(("resource", resource(random))),
        _ => members.push(("text", text(random))),
    }
    object(random, members)
}

fn system_prompt(random: &mut Random) -> Value {
    let mode = json!(random.pick(&["append", "override", "other"]));
    let members = vec![("mode", mode), ("content", list(random, block))];
    if random.below(2) == 0 { Value::Null } else { object(random, members) }
}

fn opening(random: &mut Random) -> Value {
    let mut members = vec![("sessionId", text(random)), ("cwd", text(random))];
    members.push(("mcpServers", list(random, server)));
    if random.below(3) == 0 {
        members.push(("additionalDirectories", list(random, text)));
    }
    if random.below(3) == 0 {
        members.push(("systemPrompt", system_prompt(random)));
    }
    object(random, members)
}

/// The parameters of `session/list`, which can be left out.
#[derive(Debug, serde::Deserialize)]
#[serde(from = "Option<schema::ListSessionsRequest>")]
struct Listing(#[allow(dead_code)] schema::ListSessionsRequest);

impl From<Option<schema::ListSessionsRequest>> for Listing {
    fn from(request: Option<schema::ListSessionsRequest>) -> Self {
        Self(request.unwrap_or_default())
    }
}

/// What both sides make of some parameters. A value that the crate has read is written by it and
/// then read by kiss, so that both have the same form.
fn compare<Theirs, Ours>(params: &Value) -> (String, String)
where
    Theirs: DeserializeOwned + Serialize,
    Ours: DeserializeOwned + Debug,
{
    let expected = match serde_json::from_value::<Theirs>(params.clone()) {
        Ok(theirs) => {
            let written = serde_json::to_value(theirs).unwrap();
            match serde_json::from_value::<Ours>(written.clone()) {
                Ok(ours) => format!("{ours:?}"),
                Err(error) => format!("kiss cannot read {written}: {error}"),
            }
        }
        Err(error) => error.to_string(),
    };
    let actual = match wire::params::<Ours>(params.clone()) {
        Ok(ours) => format!("{ours:?}"),
        Err(error) => match error.data {
            Some(Value::Object(data)) => data["error"].as_str().unwrap().to_owned(),
            data => format!("{data:?}"),
        },
    };
    (expected, actual)
}

fn compare_params(random: &mut Random) -> (Value, (String, String)) {
    let choice = random.below(9);
    let params = match choice {
        0..=2 => opening(random),
        3 => {
            let members = vec![("cwd", text(random)), ("cursor", text(random))];
            object(random, members)
        }
        4..=6 => {
            let members = vec![("sessionId", text(random))];
            object(random, members)
        }
        7 => {
            let mut members = vec![("sessionId", text(random)), ("configId", text(random))];
            members.push(("value", if random.below(3) == 0 { json!(true) } else { text(random) }));
            if random.below(2) == 0 {
                members.push(("type", json!(random.pick(&["boolean", "select", "id"]))));
            }
            object(random, members)
        }
        _ => {
            let members = vec![("sessionId", text(random)), ("prompt", list(random, block))];
            object(random, members)
        }
    };
    // Other parameters are refused with the line.
    let params = match params {
        Value::Object(_) | Value::Array(_) => params,
        _ => Value::Null,
    };
    let answers = match choice {
        0 => compare::<v1::NewSessionRequest, schema::NewSessionRequest>(&params),
        1 => compare::<v1::LoadSessionRequest, schema::LoadSessionRequest>(&params),
        2 => compare::<v1::ResumeSessionRequest, schema::ResumeSessionRequest>(&params),
        3 => compare::<v1::ListSessionsRequest, Listing>(&params),
        4 => compare::<v1::DeleteSessionRequest, schema::DeleteSessionRequest>(&params),
        5 => compare::<v1::CloseSessionRequest, schema::CloseSessionRequest>(&params),
        6 => compare::<v1::CancelNotification, schema::CancelNotification>(&params),
        7 => compare::<v1::SetSessionConfigOptionRequest, schema::SetSessionConfigOptionRequest>(&params),
        _ => compare::<v1::PromptRequest, schema::PromptRequest>(&params),
    };
    (params, answers)
}

fn compare_line(random: &mut Random) -> (Value, (String, String)) {
    let id = match random.below(4) {
        0 => json!(random.pick(&["", "a"])),
        1 => json!(i64::MIN),
        _ => json!(7),
    };
    let mut members = vec![("jsonrpc", json!("2.0")), ("id", id), ("method", json!("x"))];
    members.push(("params", json!({"a": [1]})));
    for key in ["result", "error"] {
        if random.below(6) == 0 {
            members.push((key, any(random)));
        }
    }
    let mut line = object(random, members).to_string();
    if random.below(10) == 0 {
        let cut = line.floor_char_boundary(random.below(line.len() + 1));
        line.truncate(cut);
    }
    let expected = match TransportFrame::parse_json(&line) {
        TransportFrame::Single(RawJsonRpcMessage::Request(request)) => {
            let params = serde_json::to_value(&request).unwrap()["params"].take();
            let id = serde_json::to_value(&request.id).unwrap();
            format!("request {id} {} {params}", request.method)
        }
        TransportFrame::Single(RawJsonRpcMessage::Notification(notification)) => {
            let params = serde_json::to_value(&notification).unwrap()["params"].take();
            format!("notification {} {params}", notification.method)
        }
        TransportFrame::Single(RawJsonRpcMessage::Response(_)) => "answer".to_owned(),
        TransportFrame::Malformed { error, .. } => {
            // The crate drops wrong messages that look like answers.
            let is_answer = serde_json::from_str::<Value>(&line).is_ok_and(|value| {
                value.get("method").is_none()
                    && (value.get("result").is_some() || value.get("error").is_some())
            });
            if is_answer { "answer".to_owned() } else { serde_json::to_string(&error).unwrap() }
        }
        frame => format!("{frame:?}"),
    };
    let actual = match wire::read(&line) {
        Ok(Some(wire::Message::Request { id, method, params })) => {
            format!("request {id} {method} {params}")
        }
        Ok(Some(wire::Message::Notification { method, params })) => {
            format!("notification {method} {params}")
        }
        Ok(None) => "answer".to_owned(),
        Err(error) => serde_json::to_string(&error).unwrap(),
    };
    (json!(line), (expected, actual))
}

pub fn check(count: usize, seed: u64) {
    let mut random = Random(seed);
    let (mut lines, mut differences) = (0, 0);
    for _ in 0..count {
        let is_line = random.below(4) == 0;
        lines += usize::from(is_line);
        let (input, (expected, actual)) =
            if is_line { compare_line(&mut random) } else { compare_params(&mut random) };
        if expected != actual {
            differences += 1;
            if differences <= 20 {
                println!("DIFFERENT: {input}\n  crate {expected}\n  kiss  {actual}");
            }
        }
    }
    println!("{lines} lines, {} parameters: {differences} differences", count - lines);
    std::process::exit(i32::from(differences > 0));
}
