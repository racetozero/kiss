//! What the nodes of a header stand for, in the core schema of YAML 1.2.

use super::parse::{Content, DEPTH_MAX, Document, Node, Tag};
use super::scan::Fault;
use std::cell::Cell;

/// What a scalar stands for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Type {
    Text,
    Bool(bool),
    Null,
    Number,
    /// `.inf`, `.nan` and numbers that do not fit, which no header may have.
    NotFinite,
}

/// Reads the nodes of a document in order, and checks them on the way.
pub struct Reader<'a> {
    document: &'a Document<'a>,
    /// The number of nodes that were read, and how deep the current one is. An
    /// alias counts as all its nodes, so that a short text cannot stand for
    /// endless ones.
    visits: Cell<usize>,
    depth: Cell<usize>,
}

/// A key and its value, by their places.
pub type Entry = (usize, usize);

const VISITS_MAX: usize = 250_000;

impl<'a> Reader<'a> {
    pub fn new(document: &'a Document<'a>) -> Self {
        Self {
            document,
            visits: Cell::new(0),
            depth: Cell::new(0),
        }
    }

    /// Reads the fault that ends the nodes, if there is one.
    pub fn finish(&self) -> Result<(), Fault> {
        self.document.fault.clone().map_or(Ok(()), Err)
    }

    /// The node at `place`, or the one that an alias stands for, with its own
    /// place.
    pub fn node(&self, place: usize) -> Result<(usize, &'a Node<'a>), Fault> {
        let nodes = &self.document.nodes;
        let Some(node) = nodes.get(place) else {
            self.finish()?;
            unreachable!("a document without a fault is complete")
        };
        let Content::Alias(target) = node.content else {
            return Ok((place, node));
        };
        match &nodes[target].content {
            Content::Sequence { end } | Content::Mapping { end }
                if end.is_none_or(|end| end > place) =>
            {
                let why = "recursive references require weak recursion types";
                Err(Fault::new(node.at, why))
            }
            _ => Ok((target, &nodes[target])),
        }
    }

    /// The place after the node at `place`.
    fn after(&self, place: usize) -> Result<usize, Fault> {
        match self.document.nodes.get(place).map(|node| &node.content) {
            Some(Content::Sequence { end } | Content::Mapping { end }) => {
                if end.is_none() {
                    self.finish()?;
                }
                Ok(end.expect("a document without a fault is complete"))
            }
            Some(_) => Ok(place + 1),
            None => self.node(place).map(|(place, _)| place),
        }
    }

    /// Counts `node` and reads what is in it.
    pub fn visit<T>(
        &self,
        node: &Node,
        read: impl FnOnce() -> Result<T, Fault>,
    ) -> Result<T, Fault> {
        let (visits, depth) = (self.visits.get() + 1, self.depth.get() + 1);
        if visits > VISITS_MAX {
            return node.fail(format!("budget breached: Nodes {{ nodes: {visits} }}"));
        }
        if depth > DEPTH_MAX && !matches!(node.content, Content::Scalar { .. }) {
            return node.fail(format!("budget breached: Depth {{ depth: {depth} }}"));
        }
        self.visits.set(visits);
        self.depth.set(depth);
        let result = read();
        self.depth.set(depth - 1);
        result
    }

    /// Checks the node at `place` and everything in it. The answer is the
    /// place after it.
    pub fn check(&self, place: usize) -> Result<usize, Fault> {
        let (inner, node) = self.node(place)?;
        if node.tag.is_name() {
            // It is read as a whole before its parts are checked.
            self.after(inner)?;
        }
        self.visit(node, || match node.content {
            Content::Scalar { .. } => node.scalar_type().map(drop),
            Content::Sequence { end } => {
                let mut item = inner + 1;
                while Some(item) != end {
                    item = self.check(item)?;
                }
                Ok(())
            }
            Content::Mapping { .. } => {
                let check_key = |key| self.check(key).map(drop);
                self.entries(inner, check_key).map(drop)
            }
            Content::Alias(_) => unreachable!("an anchor belongs to a node of its own"),
        })?;
        if inner == place {
            self.after(place)
        } else {
            Ok(place + 1)
        }
    }

    /// Checks the mapping at `place`, whose keys pass `check_key`. The answer
    /// is its entries: its own, and then those that `<<` merges into it.
    pub fn entries(
        &self,
        place: usize,
        check_key: impl Fn(usize) -> Result<(), Fault>,
    ) -> Result<Vec<Entry>, Fault> {
        let Content::Mapping { end } = self.document.nodes[place].content else {
            unreachable!("the caller has seen a mapping")
        };
        let mut entries = Vec::new();
        let mut merged = Vec::new();
        let mut key = place + 1;
        while Some(key) != end {
            let value = self.after(key)?;
            if self.is_merge(key)? {
                self.merge(value, &mut merged)?;
                key = self.after(value)?;
                continue;
            }
            self.check_repeated(&entries, key)?;
            check_key(key)?;
            entries.push((key, value));
            key = self.check(value)?;
        }
        for entry in merged {
            if !self.has(&entries, entry.0)? {
                check_key(entry.0)?;
                self.check(entry.1)?;
                entries.push(entry);
            }
        }
        Ok(entries)
    }

    /// Adds the entries of a value of `<<`: a mapping, or a list of them.
    fn merge(&self, place: usize, merged: &mut Vec<Entry>) -> Result<(), Fault> {
        let (inner, node) = self.node(place)?;
        self.visit(node, || match node.content {
            Content::Scalar { .. } if node.is_null() => Ok(()),
            Content::Sequence { end } => {
                let mut item = inner + 1;
                while Some(item) != end {
                    let after = self.after(item)?;
                    self.merge(item, merged)?;
                    item = after;
                }
                Ok(())
            }
            Content::Mapping { end } => {
                self.after(inner)?;
                let start = merged.len();
                let mut nested = Vec::new();
                let mut key = inner + 1;
                while Some(key) != end {
                    let value = self.after(key)?;
                    if self.is_merge(key)? {
                        self.merge(value, &mut nested)?;
                    } else {
                        merged.push((key, value));
                    }
                    key = self.after(value)?;
                }
                for index in start..merged.len() {
                    self.check_repeated(&merged[start..index], merged[index].0)?;
                }
                merged.append(&mut nested);
                Ok(())
            }
            _ => node.fail("YAML merge value must be mapping or sequence of mappings"),
        })
    }

    fn is_merge(&self, key: usize) -> Result<bool, Fault> {
        let node = self.node(key)?.1;
        Ok(match &node.content {
            Content::Scalar { text, is_plain } => {
                text == "<<" && (node.tag == Tag::Merge || node.tag == Tag::None && *is_plain)
            }
            _ => false,
        })
    }

    // ----- equal keys -------------------------------------------------------

    fn has(&self, entries: &[Entry], key: usize) -> Result<bool, Fault> {
        for (other, _) in entries {
            if self.is_same(*other, key)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn check_repeated(&self, entries: &[Entry], key: usize) -> Result<(), Fault> {
        if !self.has(entries, key)? {
            return Ok(());
        }
        let node = self.node(key)?.1;
        let name = match &node.content {
            Content::Scalar { text, .. } if node.can_be_text() => format!(": {text}"),
            _ => String::new(),
        };
        let why =
            format!("duplicate mapping key{name}, set DuplicateKeyPolicy in Options if acceptable");
        Err(Fault::new(node.at, why))
    }

    /// Whether two nodes are the same key. Whole numbers are compared by their
    /// value, other scalars by their text and tag, and the entries of a mapping
    /// have no order.
    fn is_same(&self, a: usize, b: usize) -> Result<bool, Fault> {
        let ((a, a_node), (b, b_node)) = (self.node(a)?, self.node(b)?);
        if a == b {
            return Ok(true);
        }
        let (Content::Scalar { text: a, .. }, Content::Scalar { text: b, .. }) =
            (&a_node.content, &b_node.content)
        else {
            return self.visit(a_node, || self.is_same_collection((a, a_node), (b, b_node)));
        };
        Ok(match (a_node.key_integer(), b_node.key_integer()) {
            (None, None) => a == b && a_node.key_tag() == b_node.key_tag(),
            (a, b) => a == b,
        })
    }

    fn is_same_collection(
        &self,
        (a, a_node): (usize, &Node),
        (b, b_node): (usize, &Node),
    ) -> Result<bool, Fault> {
        match (&a_node.content, &b_node.content) {
            (Content::Sequence { end: a_end }, Content::Sequence { end: b_end }) => {
                let (mut a, mut b) = (a + 1, b + 1);
                while Some(a) != *a_end && Some(b) != *b_end {
                    if !self.is_same(a, b)? {
                        return Ok(false);
                    }
                    (a, b) = (self.after(a)?, self.after(b)?);
                }
                let are_both_over = Some(a) == *a_end && Some(b) == *b_end;
                Ok(are_both_over && a_node.key_tag() == b_node.key_tag())
            }
            (Content::Mapping { end: a_end }, Content::Mapping { end: b_end }) => {
                let a = self.pairs(a, *a_end)?;
                let mut b = self.pairs(b, *b_end)?;
                if a.len() != b.len() || a_node.key_tag() != b_node.key_tag() {
                    return Ok(false);
                }
                for (key, value) in a {
                    let mut found = None;
                    for (index, other) in b.iter().enumerate() {
                        if self.is_same(key, other.0)? && self.is_same(value, other.1)? {
                            found = Some(index);
                            break;
                        }
                    }
                    let Some(index) = found else {
                        return Ok(false);
                    };
                    b.swap_remove(index);
                }
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// The keys and values of the mapping at `place`, as they are written.
    fn pairs(&self, place: usize, end: Option<usize>) -> Result<Vec<Entry>, Fault> {
        let mut pairs = Vec::new();
        let mut key = place + 1;
        while Some(key) != end {
            let value = self.after(key)?;
            pairs.push((key, value));
            key = self.after(value)?;
        }
        Ok(pairs)
    }
}

impl<'a> Node<'a> {
    fn fail<T>(&self, why: impl Into<std::borrow::Cow<'static, str>>) -> Result<T, Fault> {
        Err(Fault::new(self.at, why))
    }

    /// Whether the tag allows a text.
    fn can_be_text(&self) -> bool {
        matches!(
            self.tag,
            Tag::None
                | Tag::NonSpecific
                | Tag::Text
                | Tag::Include
                | Tag::Merge
                | Tag::Value
                | Tag::Custom(_)
        )
    }

    /// Whether the scalar is a null: by its tag, or as a plain `~`.
    pub fn is_null(&self) -> bool {
        self.tag == Tag::Null || self.can_be_text() && self.looks_null()
    }

    /// Whether the scalar is a plain `~` that no tag makes a text.
    fn looks_null(&self) -> bool {
        match &self.content {
            Content::Scalar { text, is_plain } => {
                *is_plain
                    && matches!(&**text, "" | "~" | "null" | "Null" | "NULL")
                    && !matches!(self.tag, Tag::Text | Tag::NonSpecific)
            }
            _ => false,
        }
    }

    /// The text of a key, whatever it looks like.
    pub fn key_text(&self) -> Result<String, Fault> {
        match self.content {
            _ if self.tag == Tag::Null || self.looks_null() => {
                self.fail("cannot deserialize null into string; use Option<String>")
            }
            Content::Scalar { .. } if self.tag == Tag::Binary || self.can_be_text() => self.text(),
            Content::Scalar { .. } => self.fail("cannot deserialize tagged scalar into string"),
            _ => self.fail("expected string scalar"),
        }
    }

    /// The text of a scalar.
    pub fn text(&self) -> Result<String, Fault> {
        use base64::Engine as _;
        let Content::Scalar { text, .. } = &self.content else {
            return Ok(String::new());
        };
        if self.tag != Tag::Binary {
            return Ok(text.to_string());
        }
        let text: String = text.split_ascii_whitespace().collect();
        match base64::engine::general_purpose::STANDARD.decode(text) {
            Ok(bytes) => String::from_utf8(bytes).or_else(|_| {
                self.fail(
                    "!!binary scalar is not valid UTF-8 so cannot be stored into string. If you just use !!binary for documentation/annotation, set ignore_binary_tag_for_string in Options",
                )
            }),
            Err(_) => self.fail("invalid !!binary base64"),
        }
    }

    /// The type of the scalar, by its tag and its text.
    pub fn scalar_type(&self) -> Result<Type, Fault> {
        let Content::Scalar { text, is_plain } = &self.content else {
            unreachable!("only a scalar has a type")
        };
        let trimmed = text.trim_matches([' ', '\t', '\r', '\n']);
        let kind = match self.tag {
            _ if self.is_null() => Type::Null,
            Tag::Bool => match plain_type(trimmed) {
                kind @ Type::Bool(_) => kind,
                _ => return self.fail("invalid boolean (strict mode expects true/false)"),
            },
            Tag::Int if fits_64_bits(trimmed) => Type::Number,
            Tag::Int if trimmed.starts_with('-') => return self.fail("invalid i64"),
            Tag::Int => return self.fail("invalid u64"),
            Tag::Float => match float_type(trimmed) {
                Type::Text if is_nan(trimmed.get(1..).unwrap_or("")) => Type::NotFinite,
                Type::Text => return self.fail("invalid floating point"),
                kind => kind,
            },
            Tag::Angle => return self.fail("invalid floating point"),
            Tag::Binary => self.text().map(|_| Type::Text)?,
            Tag::Timestamp => {
                return self.fail("cannot deserialize tagged scalar into string");
            }
            Tag::Text | Tag::NonSpecific => Type::Text,
            _ if !is_plain => Type::Text,
            _ => plain_type(trimmed),
        };
        if kind == Type::NotFinite {
            return self.fail(format!(
                "non-finite float `{text}` rejected by the configured policy"
            ));
        }
        Ok(kind)
    }

    /// The number that a key stands for, as a sign and a size.
    fn key_integer(&self) -> Option<(bool, u128)> {
        match &self.content {
            Content::Scalar { text, is_plain }
                if self.tag == Tag::Int || self.tag == Tag::None && *is_plain =>
            {
                integer(text.trim_matches([' ', '\t', '\r', '\n']))
            }
            _ => None,
        }
    }

    /// The tag by which keys differ.
    fn key_tag(&self) -> &Tag<'a> {
        match (&self.tag, &self.content) {
            (Tag::Custom(_), _) => &self.tag,
            (Tag::None, Content::Scalar { .. }) if self.is_null() => &Tag::Null,
            (_, Content::Scalar { .. }) if self.can_be_text() => &Tag::Text,
            (Tag::None | Tag::NonSpecific, Content::Sequence { .. }) => &Tag::Sequence,
            (Tag::None | Tag::NonSpecific, Content::Mapping { .. }) => &Tag::Mapping,
            _ => &self.tag,
        }
    }
}

fn is_nan(text: &str) -> bool {
    matches!(text, ".nan" | ".NaN" | ".NAN")
}

/// The type of a scalar without quotes and without a tag.
fn plain_type(text: &str) -> Type {
    match text {
        "true" | "True" | "TRUE" => return Type::Bool(true),
        "false" | "False" | "FALSE" => return Type::Bool(false),
        _ => {}
    }
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    if matches!(digits.get(..2), Some("0X" | "0O" | "0B")) {
        Type::Text
    } else if fits_64_bits(text) {
        Type::Number
    } else {
        float_type(text)
    }
}

/// The type of a text that is no whole number.
fn float_type(text: &str) -> Type {
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    if matches!(digits, ".inf" | ".Inf" | ".INF") || is_nan(text) {
        return Type::NotFinite;
    }
    match text.parse::<f64>() {
        Ok(value) if value.is_finite() => Type::Number,
        // Rust also reads words such as `inf`, which YAML does not.
        Ok(_) if digits.starts_with(|c: char| c.is_ascii_digit()) => Type::NotFinite,
        _ => Type::Text,
    }
}

fn fits_64_bits(text: &str) -> bool {
    match integer(text) {
        Some((true, size)) => size <= 1 << 63,
        Some((false, size)) => size <= u64::MAX.into(),
        None => false,
    }
}

/// A whole number as its sign and its size. It can have a prefix such as `0x`,
/// and single underscores between its digits.
fn integer(text: &str) -> Option<(bool, u128)> {
    let is_negative = text.starts_with('-');
    let number = text.strip_prefix(['+', '-']).unwrap_or(text);
    let (radix, digits) = match number.get(..2) {
        Some("0x" | "0X") => (16, &number[2..]),
        Some("0o" | "0O") => (8, &number[2..]),
        Some("0b" | "0B") => (2, &number[2..]),
        _ if number.starts_with('0') && number != "0" => return None,
        _ => (10, number),
    };
    let mut size = 0u128;
    for part in digits.split('_') {
        if part.is_empty() {
            return None;
        }
        for c in part.chars() {
            let digit = c.to_digit(radix)?;
            size = size.checked_mul(radix.into())?.checked_add(digit.into())?;
        }
    }
    let limit = if is_negative { 1 << 127 } else { u128::MAX };
    (size <= limit).then_some((is_negative && size > 0, size))
}
