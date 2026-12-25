//! JSON Schema validation, with the errors that a model reads to correct its tool call.
//!
//! The order and the words of the errors are those of the crate `jsonschema` 0.64, which this
//! crate replaces, because models and tests know them. It reads drafts 4, 6, 7, 2019-09 and
//! 2020-12 and never fetches anything: a schema that refers to an unknown document is broken.
//!
//! A schema goes through these steps: [`check`] tells whether it is one, [`document`] finds what
//! its references mean, [`compile`] turns it into a list of checks, and [`validate`] runs them.
#![forbid(unsafe_code)]

mod backtrack;
mod check;
mod compile;
mod document;
mod ecma;
mod format;
mod mask;
mod metaschemas;
mod number;
mod pattern;
mod uri;
mod validate;

use compile::Compiled;
use document::Draft;
use serde_json::Value;
use std::fmt;

/// A compiled schema, to check many values with.
pub struct Validator<'a>(Compiled<'a>);

impl<'a> Validator<'a> {
    /// Compiles `schema`, which has the draft that its `$schema` names, or else 2020-12.
    pub fn new(schema: &'a Value) -> Result<Self, SchemaError> {
        let draft = Draft::Draft202012.of(schema);
        check::check_schema(schema, draft)?;
        compile::compile(schema, draft).map(Self)
    }

    /// The rules that `value` breaks, `limit` at most. It is valid when there are none.
    pub fn errors(&self, value: &Value, limit: usize) -> Vec<ValidationError> {
        self.0.errors(value, limit)
    }

    /// One rule that `value` breaks, or `None` when it is valid.
    pub fn error(&self, value: &Value) -> Option<ValidationError> {
        self.0.error(value)
    }
}

/// The schema cannot be used: it breaks its meta-schema, or a reference in it leads nowhere.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaError(String);

impl fmt::Display for SchemaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SchemaError {}

/// One broken rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationError {
    path: String,
    message: String,
}

impl ValidationError {
    /// Where the rule is broken, as a JSON pointer into the value. It is empty for the whole value.
    pub fn path(&self) -> &str {
        &self.path
    }
}

impl fmt::Display for ValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ValidationError {}

#[cfg(test)]
mod tests;
