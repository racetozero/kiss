//! Whether a schema is one: it satisfies the meta-schema of its draft.

use crate::compile::{Compiled, compile_meta};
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
    keywords.iter().all(|(keyword, value)| match value {
        Value::String(text) => match keyword.as_str() {
            "type" => is_type(value),
            "pattern" => is_pattern(text),
            "$ref" => is_reference(text),
            "$id" => !text.contains('#') && is_reference(text),
            "$schema" => draft != Draft::Unknown && Draft::of_uri(text) == draft,
            "title" | "description" | "$comment" | "format" | "default" | "const" => true,
            keyword => !is_keyword(keyword),
        },
        Value::Number(number) => match keyword.as_str() {
            "minLength" | "maxLength" | "minItems" | "maxItems" | "minProperties"
            | "maxProperties" | "minContains" | "maxContains" => number.is_u64(),
            "minimum" | "maximum" | "default" | "const" => true,
            "exclusiveMinimum" | "exclusiveMaximum" => draft > Draft::Draft4,
            "multipleOf" => number.as_f64().is_some_and(|number| number > 0.0),
            keyword => !is_keyword(keyword),
        },
        Value::Bool(_) => match keyword.as_str() {
            "uniqueItems"
            | "default"
            | "const"
            | "readOnly"
            | "writeOnly"
            | "deprecated"
            | "additionalProperties" => true,
            "items" | "not" | "contains" | "propertyNames" | "if" | "then" | "else" => {
                draft > Draft::Draft4
            }
            keyword => !is_keyword(keyword),
        },
        Value::Array(items) => match keyword.as_str() {
            "type" => !items.is_empty() && items.iter().all(is_type) && is_unique(items),
            "enum" => !items.is_empty() && (!draft.is_legacy() || is_unique(items)),
            "required" => {
                !items.is_empty() && items.iter().all(Value::is_string) && is_unique(items)
            }
            "allOf" | "anyOf" | "oneOf" => !items.is_empty() && items.iter().all(is_sound),
            "examples" | "default" | "const" => true,
            keyword => !is_keyword(keyword),
        },
        Value::Object(members) => match keyword.as_str() {
            "properties" | "$defs" | "definitions" | "dependentSchemas" => {
                members.values().all(is_sound)
            }
            "patternProperties" => {
                members.keys().all(|name| is_pattern(name)) && members.values().all(is_sound)
            }
            "items"
            | "additionalProperties"
            | "not"
            | "contains"
            | "propertyNames"
            | "if"
            | "then"
            | "else" => is_sound(value),
            "default" | "const" => true,
            keyword => !is_keyword(keyword),
        },
        Value::Null => matches!(keyword.as_str(), "default" | "const") || !is_keyword(keyword),
    })
}

fn is_type(value: &Value) -> bool {
    let name = value.as_str();
    name.is_some_and(|name| crate::compile::TYPES.contains(&name))
}

/// Whether some draft gives `keyword` a meaning, so that its meta-schema says what it may be.
fn is_keyword(keyword: &str) -> bool {
    matches!(
        keyword,
        "type"
            | "pattern"
            | "title"
            | "description"
            | "format"
            | "default"
            | "const"
            | "enum"
            | "examples"
            | "required"
            | "properties"
            | "definitions"
            | "patternProperties"
            | "additionalProperties"
            | "propertyNames"
            | "items"
            | "additionalItems"
            | "prefixItems"
            | "contains"
            | "minContains"
            | "maxContains"
            | "allOf"
            | "anyOf"
            | "oneOf"
            | "not"
            | "if"
            | "then"
            | "else"
            | "dependencies"
            | "dependentSchemas"
            | "dependentRequired"
            | "minLength"
            | "maxLength"
            | "minItems"
            | "maxItems"
            | "minProperties"
            | "maxProperties"
            | "minimum"
            | "maximum"
            | "exclusiveMinimum"
            | "exclusiveMaximum"
            | "multipleOf"
            | "uniqueItems"
            | "readOnly"
            | "writeOnly"
            | "deprecated"
            | "contentEncoding"
            | "contentMediaType"
            | "contentSchema"
            | "unevaluatedItems"
            | "unevaluatedProperties"
            | "id"
    ) || keyword.starts_with('$')
}
