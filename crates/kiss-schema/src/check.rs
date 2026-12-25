//! Whether a schema is one: it satisfies the meta-schema of its draft.

use crate::compile::{Compiled, TYPES, compile_meta};
use crate::document::Draft;
use crate::number::is_unique;
use crate::{SchemaError, ecma, uri};
use serde_json::Value;
use std::sync::OnceLock;

/// Checks a schema against the meta-schema of its draft. A schema of another draft inside it has
/// to satisfy its own.
pub(crate) fn check_schema(schema: &Value, draft: Draft) -> Result<(), SchemaError> {
    if schema.is_boolean() || is_plainly_sound(schema, draft) {
        return Ok(());
    }
    let mut others = Vec::new();
    find_other_drafts(schema, draft, draft, &mut others);
    let reduced;
    let own = if others.is_empty() {
        schema
    } else {
        reduced = without(schema, &others);
        &reduced
    };
    if own.as_object().is_none_or(|own| !own.is_empty())
        && let Some(error) = meta(draft)?.error(own)
    {
        return Err(SchemaError(error.message));
    }
    others
        .into_iter()
        .try_for_each(|(schema, draft)| check_schema(schema, draft))
}

/// The compiled meta-schema of `draft`, which costs more than most schemas.
fn meta(draft: Draft) -> Result<&'static Compiled<'static>, SchemaError> {
    static COMPILED: [OnceLock<Compiled<'static>>; 5] = [const { OnceLock::new() }; 5];
    let cell = &COMPILED[(draft as usize).min(COMPILED.len() - 1)];
    if let Some(compiled) = cell.get() {
        return Ok(compiled);
    }
    let compiled = compile_meta(draft)?;
    Ok(cell.get_or_init(|| compiled))
}

/// The schemas below `schema` whose draft is known and is not `main`.
fn find_other_drafts<'a>(
    schema: &'a Value,
    draft: Draft,
    main: Draft,
    found: &mut Vec<(&'a Value, Draft)>,
) {
    for (_, child) in draft.schemas_in(schema) {
        let own = draft.of(child);
        if own != main && own != Draft::Unknown {
            found.push((child, own));
        } else {
            find_other_drafts(child, own, main, found);
        }
    }
}

/// A copy of `value` with `{}` in the place of each of `schemas`.
fn without(value: &Value, schemas: &[(&Value, Draft)]) -> Value {
    if schemas
        .iter()
        .any(|(schema, _)| std::ptr::eq(*schema, value))
    {
        return Value::Object(serde_json::Map::new());
    }
    match value {
        Value::Array(items) => items.iter().map(|item| without(item, schemas)).collect(),
        Value::Object(members) => members
            .iter()
            .map(|(name, member)| (name.clone(), without(member, schemas)))
            .collect(),
        plain => plain.clone(),
    }
}

/// Whether `schema` satisfies its meta-schema, when a look at the common keywords shows it. That
/// is so for nearly every schema of a tool, and it saves the compilation of the meta-schema.
/// `false` means "not known".
fn is_plainly_sound(schema: &Value, draft: Draft) -> bool {
    let Value::Object(keywords) = schema else {
        return schema.is_boolean() && draft > Draft::Draft4;
    };
    let is_sound = |schema: &Value| is_plainly_sound(schema, draft);
    // Only the older drafts check the formats in their meta-schemas.
    let is_reference = |text: &str| !draft.is_legacy() || uri::is_uri_reference(text, false);
    let is_pattern = |text: &str| !draft.is_legacy() || ecma::is_pattern(text);
    keywords.iter().all(|(keyword, value)| {
        let text = value.as_str();
        let items = value.as_array();
        let members = value.as_object();
        match keyword.as_str() {
            "title" | "description" | "$comment" | "format" => text.is_some(),
            "type" => {
                is_type(value)
                    || items.is_some_and(|items| {
                        !items.is_empty() && items.iter().all(is_type) && is_unique(items)
                    })
            }
            "properties" | "$defs" | "definitions" | "dependentSchemas" => {
                members.is_some_and(|members| members.values().all(is_sound))
            }
            "patternProperties" => members.is_some_and(|members| {
                members.keys().all(|name| is_pattern(name)) && members.values().all(is_sound)
            }),
            "additionalProperties" => value.is_boolean() || is_sound(value),
            "items" | "not" | "contains" | "propertyNames" | "if" | "then" | "else" => {
                is_sound(value)
            }
            "allOf" | "anyOf" | "oneOf" => {
                items.is_some_and(|items| !items.is_empty() && items.iter().all(is_sound))
            }
            "required" => items.is_some_and(|items| {
                (draft > Draft::Draft4 || !items.is_empty())
                    && items.iter().all(Value::is_string)
                    && is_unique(items)
            }),
            "enum" => items
                .is_some_and(|items| !draft.is_legacy() || !items.is_empty() && is_unique(items)),
            "const" | "default" => true,
            "examples" => items.is_some(),
            "minLength" | "maxLength" | "minItems" | "maxItems" | "minProperties"
            | "maxProperties" | "minContains" | "maxContains" => value.is_u64(),
            "minimum" | "maximum" => value.is_number(),
            "exclusiveMinimum" | "exclusiveMaximum" => value.is_number() && draft > Draft::Draft4,
            "multipleOf" => value.as_f64().is_some_and(|number| number > 0.0),
            "uniqueItems" | "readOnly" | "writeOnly" | "deprecated" => value.is_boolean(),
            "pattern" => text.is_some_and(is_pattern),
            "$ref" => text.is_some_and(is_reference),
            "$id" => text.is_some_and(|text| !text.contains('#') && is_reference(text)),
            "$schema" => {
                draft != Draft::Unknown && text.is_some_and(|text| Draft::of_uri(text) == draft)
            }
            // The rest is rare, so the meta-schema decides.
            "additionalItems"
            | "prefixItems"
            | "dependencies"
            | "dependentRequired"
            | "contentEncoding"
            | "contentMediaType"
            | "contentSchema"
            | "unevaluatedItems"
            | "unevaluatedProperties"
            | "id" => false,
            // Words that no draft knows can say anything.
            keyword => !keyword.starts_with('$'),
        }
    })
}

fn is_type(value: &Value) -> bool {
    let name = value.as_str();
    name.is_some_and(|name| TYPES.contains(&name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// If a tool schema gains a keyword that this look does not know, add the keyword there or
    /// accept the cost of the meta-schema on purpose.
    #[test]
    fn common_schemas_need_no_meta_schema() {
        for schema in [
            json!({"type": "object", "properties": {}, "required": []}),
            json!({"$schema": "http://json-schema.org/draft-07/schema#", "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "x", "minLength": 1, "pattern": "^/"},
                    "kind": {"anyOf": [{"$ref": "#/definitions/k"}, {"type": "null"}], "default": null}
                },
                "definitions": {"k": {"enum": ["a", "b"], "title": "K"}},
                "additionalProperties": false, "x-order": 3}),
        ] {
            assert!(
                is_plainly_sound(&schema, Draft::Draft202012.of(&schema)),
                "{schema}"
            );
        }
    }

    #[test]
    fn the_look_accepts_nothing_that_the_meta_schema_refuses() {
        let drafts = [
            Draft::Draft4,
            Draft::Draft6,
            Draft::Draft7,
            Draft::Draft201909,
            Draft::Draft202012,
        ];
        let values = [
            json!(null),
            json!(true),
            json!(-1),
            json!(0),
            json!(1.5),
            json!(""),
            json!("("),
            json!("a b#"),
            json!("null"),
            json!([]),
            json!(["a", "a"]),
            json!(["null", "array"]),
            json!([{}]),
            json!([true]),
            json!({}),
            json!({"a": {}}),
            json!({"(": true}),
            json!({"a": 5}),
            json!({"type": 5}),
        ];
        let known = [
            "title",
            "description",
            "$comment",
            "format",
            "type",
            "properties",
            "$defs",
            "definitions",
            "dependentSchemas",
            "patternProperties",
            "additionalProperties",
            "items",
            "not",
            "contains",
            "propertyNames",
            "if",
            "then",
            "else",
            "allOf",
            "anyOf",
            "oneOf",
            "required",
            "enum",
            "const",
            "default",
            "examples",
            "minLength",
            "maxLength",
            "minItems",
            "maxItems",
            "minProperties",
            "maxProperties",
            "minContains",
            "maxContains",
            "minimum",
            "maximum",
            "exclusiveMinimum",
            "exclusiveMaximum",
            "multipleOf",
            "uniqueItems",
            "readOnly",
            "writeOnly",
            "deprecated",
            "pattern",
            "$ref",
            "$id",
            "$schema",
            "$anchor",
            "additionalItems",
            "prefixItems",
            "dependencies",
            "dependentRequired",
            "id",
            "contentEncoding",
            "contentMediaType",
            "contentSchema",
            "unevaluatedItems",
            "unevaluatedProperties",
            "$vocabulary",
            "$dynamicRef",
            "$dynamicAnchor",
            "x-own",
        ];
        let mut accepted = 0;
        for draft in drafts {
            for (keyword, value) in known
                .iter()
                .flat_map(|k| values.iter().map(move |v| (k, v)))
            {
                let schema = json!({ *keyword: value });
                if is_plainly_sound(&schema, draft) {
                    accepted += 1;
                    let error = meta(draft).unwrap().error(&schema);
                    assert_eq!(error, None, "{schema} in {draft:?}");
                }
            }
        }
        assert!(accepted > 800, "only {accepted} accepted");
    }
}
