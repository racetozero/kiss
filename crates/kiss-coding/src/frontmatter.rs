//! The YAML header of skills and prompt templates.
//!
//! The reader keeps to the YAML that such headers have used so far, with the
//! same error texts. Its rules come from the crates `serde-saphyr` and
//! `granit-parser`, which kiss used before; `blood/oracle/kiss-rs` compares
//! both.

mod parse;
mod scan;
mod value;

use parse::{Content, Document};
pub(crate) use scan::Fault;
use value::{Reader, Type};

/// The keys that skills and prompt templates read.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Frontmatter {
    pub name: Option<String>,
    pub description: Option<String>,
    pub argument_hint: Option<String>,
    pub disable_model_invocation: bool,
}

/// Reads a header. A key whose value has another type than kiss reads counts
/// as absent, and valid YAML that is not a mapping with texts as keys has no
/// keys. Trailing line breaks of text values are removed.
pub(crate) fn parse_frontmatter(text: &str) -> Result<Frontmatter, Fault> {
    let document = Document::parse(text);
    if document.nodes.is_empty() {
        return document
            .fault
            .map_or_else(|| Ok(Frontmatter::default()), Err);
    }
    read(&document).or_else(|fault| {
        let reader = Reader::new(&document);
        match reader.check(0).and_then(|_| reader.finish()) {
            Ok(()) => Ok(Frontmatter::default()),
            Err(_) => Err(fault),
        }
    })
}

fn read(document: &Document) -> Result<Frontmatter, Fault> {
    let reader = Reader::new(document);
    let mut keys = Frontmatter::default();
    let (root, node) = reader.node(0)?;
    if !matches!(node.content, Content::Mapping { .. }) {
        if !node.is_null() {
            return Err(Fault::new(node.at, "expected mapping start"));
        }
        reader.finish()?;
        return Ok(keys);
    }
    let check_key = |key| reader.node(key)?.1.key_text().map(drop);
    let entries = reader.visit(node, || reader.entries(root, check_key))?;
    reader.finish()?;
    for (key, value) in entries {
        let name = reader.node(key)?.1.key_text()?;
        let value = reader.node(value)?.1;
        let kind = match &value.content {
            // A tag of the user's own makes the value something else.
            Content::Scalar { .. } if !value.tag.is_name() => value.scalar_type()?,
            _ => Type::Null,
        };
        let text = match kind {
            Type::Text => Some(value.text()?.trim_end_matches(['\n', '\r']).to_owned()),
            _ => None,
        };
        match name.as_str() {
            "name" => keys.name = text,
            "description" => keys.description = text,
            "argument-hint" => keys.argument_hint = text,
            "disable-model-invocation" => {
                keys.disable_model_invocation = kind == Type::Bool(true);
            }
            _ => {}
        }
    }
    Ok(keys)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frontmatter_ignores_values_of_other_types() {
        let read = |text: &str| {
            let frontmatter = parse_frontmatter(text).unwrap();
            (
                frontmatter.name,
                frontmatter.description,
                frontmatter.disable_model_invocation,
            )
        };
        assert_eq!(
            read("name: 5\ndescription: >\n  folded\n  text\ndisable-model-invocation: yes"),
            (None, Some("folded text".into()), false)
        );
        assert_eq!(
            read("title: {{TITLE}}\n1: one\ndescription: d\ndisable-model-invocation: true"),
            (None, Some("d".into()), true)
        );
        assert_eq!(read("- name\n- description"), (None, None, false));
        assert_eq!(read(""), (None, None, false));
        assert!(parse_frontmatter("description: [unclosed").is_err());
    }

    #[test]
    fn texts_can_be_quoted_folded_and_shared() {
        let read = |text: &str| parse_frontmatter(text).unwrap();
        let keys = read(
            "name: \"a: \\u00e9\" # comment\ndescription: |-\n  one\n\n  two\nargument-hint: [file]\n",
        );
        assert_eq!(keys.name.as_deref(), Some("a: é"));
        assert_eq!(keys.description.as_deref(), Some("one\n\ntwo"));
        assert_eq!(keys.argument_hint, None);
        let keys = read("base: &b {name: x, description: y}\n<<: *b\nname: 'it''s'");
        assert_eq!(keys.name.as_deref(), Some("it's"));
        assert_eq!(keys.description.as_deref(), Some("y"));
    }

    #[test]
    fn an_error_tells_the_reason_and_the_place() {
        for (text, error) in [
            (
                "description: [a, b",
                "unclosed bracket '[' at line 1, column 14",
            ),
            (
                "name: x\ndescription: with: colon",
                "mapping values are not allowed in this context at line 2, column 18",
            ),
            (
                "name: x\nname: y",
                "duplicate mapping key: name, set DuplicateKeyPolicy in Options if acceptable at line 2, column 1",
            ),
            (
                "name: x\n\tdescription: y",
                "while scanning a plain scalar, found a tab at line 1, column 7",
            ),
        ] {
            assert_eq!(parse_frontmatter(text).unwrap_err().to_string(), error);
        }
    }

    /// A short text must not take endless time or the whole stack.
    #[test]
    fn aliases_and_nesting_have_a_limit() {
        let lines =
            (1..40).map(|n| format!("a{n}: &a{n} [{}]\n", format!("*a{}, ", n - 1).repeat(9)));
        let many = std::iter::once("a0: &a0 x\n".to_owned()).chain(lines);
        let chain = (1..5_000).map(|n| format!("a{n}: &a{n} [*a{}]\n", n - 1));
        let deep = std::iter::once("a0: &a0 x\n".to_owned()).chain(chain);
        for text in [many.collect(), deep.collect(), "[".repeat(5_000)] {
            let error = parse_frontmatter(&text).unwrap_err().to_string();
            assert!(
                error.contains("budget breached") || error.contains("limit"),
                "{error}"
            );
        }
    }
}
