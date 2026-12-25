//! The headers that repeat parts of a message, so that a proxy can route it without reading its body.
//! Servers of the stateless version want them (SEP-2243). A tool can ask for some of its arguments
//! with the annotation `x-mcp-header` in its input schema.

use crate::message::STATELESS_VERSION;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use kiss_net::{HeaderMap, HeaderName, HeaderValue};
use serde_json::{Map, Value};
use std::collections::HashSet;

const ANNOTATION: &str = "x-mcp-header";

/// Adds what a server of `version` wants to see in the headers. `schema` is that of the called tool.
pub(crate) fn add_message_headers(
    headers: &mut HeaderMap,
    message: &Value,
    version: &str,
    schema: Option<&Value>,
) {
    if let Ok(version) = HeaderValue::from_str(version) {
        headers.insert("mcp-protocol-version", version);
    }
    let Some(method) = message["method"]
        .as_str()
        .filter(|_| version >= STATELESS_VERSION)
    else {
        return;
    };
    if let Ok(method) = HeaderValue::from_str(method) {
        headers.insert("mcp-method", method);
    }
    let params = &message["params"];
    let name = match method {
        "tools/call" | "prompts/get" => &params["name"],
        "resources/read" => &params["uri"],
        _ => return,
    };
    if let Some(name) = name.as_str() {
        headers.insert("mcp-name", encode(name));
    }
    let Some(schema) = schema.filter(|_| method == "tools/call") else {
        return;
    };
    for Annotated { path, header, .. } in annotations(schema) {
        let argument = path
            .iter()
            .try_fold(&params["arguments"], |value, name| value.get(name));
        let text = match argument {
            Some(Value::String(text)) => text.clone(),
            Some(value @ (Value::Bool(_) | Value::Number(_))) => value.to_string(),
            _ => continue,
        };
        if let Some(header) = header.as_str().filter(|header| !header.is_empty())
            && let Ok(name) = HeaderName::try_from(format!("mcp-param-{header}"))
        {
            headers.insert(name, encode(&text));
        }
    }
}

/// `text` as a header value. What a header cannot hold goes out as base64 in a marked form.
fn encode(text: &str) -> HeaderValue {
    let is_plain = text.bytes().all(|byte| matches!(byte, b' '..=b'~'))
        && !text.starts_with(' ')
        && !text.ends_with(' ')
        && !(text.starts_with("=?base64?") && text.ends_with("?="));
    if is_plain {
        HeaderValue::from_str(text)
    } else {
        HeaderValue::try_from(format!("=?base64?{}?=", BASE64.encode(text)))
    }
    .expect("printable ASCII is a header value")
}

/// A property of a tool's input that also goes into a header.
struct Annotated<'a> {
    /// The names from the root to the property.
    path: Vec<&'a str>,
    schema: &'a Value,
    header: &'a Value,
}

fn annotations(schema: &Value) -> Vec<Annotated<'_>> {
    fn collect<'a>(schema: &'a Value, path: &mut Vec<&'a str>, found: &mut Vec<Annotated<'a>>) {
        let Some(properties) = schema.get("properties").and_then(Value::as_object) else {
            return;
        };
        for (name, schema) in properties {
            path.push(name);
            if let Some(header) = schema.get(ANNOTATION) {
                found.push(Annotated {
                    path: path.clone(),
                    schema,
                    header,
                });
            }
            collect(schema, path, found);
            path.pop();
        }
    }
    let mut found = Vec::new();
    collect(schema, &mut Vec::new(), &mut found);
    found
}

/// Whether every annotation of a tool's input can become a header. A tool whose annotations are
/// wrong is not shown, because no call of it would have the headers that the server expects.
pub(crate) fn are_annotations_valid(schema: &Value) -> bool {
    let mut seen = HashSet::new();
    schema.get(ANNOTATION).is_none()
        && !has_stray_annotation(schema, true)
        && annotations(schema).iter().all(|annotated| {
            annotated.header.as_str().is_some_and(|header| {
                HeaderName::try_from(header).is_ok() && seen.insert(header.to_ascii_lowercase())
            }) && matches!(
                annotated.schema["type"].as_str(),
                Some("string" | "integer" | "boolean")
            )
        })
}

/// Finds an annotation that is not on a path of `properties` from the root.
fn has_stray_annotation(schema: &Value, on_path: bool) -> bool {
    let any_member = |map: &Value, on_path| {
        map.as_object().is_some_and(|map: &Map<String, Value>| {
            map.values()
                .any(|schema| has_stray_annotation(schema, on_path))
        })
    };
    match schema {
        Value::Array(items) => items.iter().any(|item| has_stray_annotation(item, false)),
        Value::Object(members) => members.iter().any(|(name, value)| match name.as_str() {
            ANNOTATION => !on_path,
            "properties" => any_member(value, on_path),
            "$defs" | "definitions" | "dependencies" | "dependentSchemas" | "patternProperties" => {
                any_member(value, false)
            }
            // These hold data or names of properties, not schemas.
            "default" | "const" | "enum" | "examples" | "dependentRequired" => false,
            _ => has_stray_annotation(value, false),
        }),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn annotated_arguments_also_go_out_as_headers() {
        let schema = json!({"type": "object", "properties": {
            "region": {"type": "string", "x-mcp-header": "Region"},
            "deep": {"type": "object", "properties": {"n": {"type": "integer", "x-mcp-header": "N"}}},
        }});
        assert!(are_annotations_valid(&schema));
        let message = json!({"method": "tools/call", "params": {
            "name": "t", "arguments": {"region": "café", "deep": {"n": 3}},
        }});
        let mut headers = HeaderMap::new();
        add_message_headers(&mut headers, &message, STATELESS_VERSION, Some(&schema));
        let mut shown: Vec<String> = headers
            .iter()
            .map(|(name, value)| format!("{name}={}", value.to_str().unwrap()))
            .collect();
        shown.sort();
        assert_eq!(
            shown,
            [
                "mcp-method=tools/call",
                "mcp-name=t",
                "mcp-param-n=3",
                "mcp-param-region==?base64?Y2Fmw6k=?=",
                "mcp-protocol-version=2026-07-28",
            ]
        );

        let mut headers = HeaderMap::new();
        add_message_headers(&mut headers, &message, "2025-11-25", Some(&schema));
        assert_eq!(headers.len(), 1);
    }

    #[test]
    fn an_annotation_must_fit_a_header() {
        for wrong in [
            json!({"x-mcp-header": "N"}),
            json!({"properties": {"a": {"type": "number", "x-mcp-header": "N"}}}),
            json!({"properties": {"a": {"type": "string", "x-mcp-header": "a b"}}}),
            json!({"properties": {"a": {"items": {"x-mcp-header": "N"}}}}),
            json!({"properties": {
                "a": {"type": "string", "x-mcp-header": "N"},
                "b": {"type": "string", "x-mcp-header": "n"},
            }}),
        ] {
            assert!(!are_annotations_valid(&wrong), "{wrong}");
        }
    }
}
