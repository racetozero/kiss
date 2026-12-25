//! The second half of the YAML reader: tokens to a flat list of nodes.

use super::scan::{Fault, Kind, Mark, Scanner, Token};
use std::borrow::Cow;
use std::collections::HashMap;

/// The tag of a node, by what it means for its value.
#[derive(Debug, Clone, PartialEq)]
pub enum Tag<'a> {
    None,
    /// `!`, which makes any scalar a text.
    NonSpecific,
    Text,
    Int,
    Float,
    Bool,
    Null,
    Sequence,
    Mapping,
    Binary,
    Timestamp,
    /// `!time`, `!degrees` and `!radians`, which no value fits.
    Angle,
    /// `!include`, which stays without effect.
    Include,
    Merge,
    /// `!!value`.
    Value,
    /// Any other one.
    Custom(Cow<'a, str>),
}

#[derive(Debug)]
pub struct Node<'a> {
    pub at: Mark,
    pub tag: Tag<'a>,
    pub content: Content<'a>,
}

#[derive(Debug)]
pub enum Content<'a> {
    Scalar {
        text: Cow<'a, str>,
        is_plain: bool,
    },
    /// The items follow. `end` is the place after them, or `None` while the
    /// parser is inside.
    Sequence {
        end: Option<usize>,
    },
    /// Keys and values follow in turn.
    Mapping {
        end: Option<usize>,
    },
    /// Stands for the node at this place.
    Alias(usize),
}

/// The deepest nesting of collections.
pub const DEPTH_MAX: usize = 64;

/// A text with one document as nodes in the order of the text. A reader gets
/// the fault only when it comes to the end of the nodes, because an earlier
/// value can have a fault of its own.
#[derive(Debug, Default)]
pub struct Document<'a> {
    pub nodes: Vec<Node<'a>>,
    pub fault: Option<Fault>,
}

impl<'a> Document<'a> {
    pub fn parse(text: &'a str) -> Self {
        let mut parser = Parser {
            scan: Scanner::new(text),
            nodes: Vec::new(),
            anchors: HashMap::new(),
            prefixes: HashMap::new(),
            depth: 0,
        };
        let fault = parser.document().err();
        Self {
            nodes: parser.nodes,
            fault,
        }
    }
}

struct Parser<'a> {
    scan: Scanner<'a>,
    nodes: Vec<Node<'a>>,
    anchors: HashMap<&'a str, usize>,
    /// What the handles of tags stand for, from `%TAG`.
    prefixes: HashMap<&'a str, Cow<'a, str>>,
    /// The number of open collections.
    depth: usize,
}

impl<'a> Parser<'a> {
    fn fail<T>(&mut self, why: &'static str) -> Result<T, Fault> {
        Err(Fault::new(self.scan.peek()?.at, why))
    }

    fn next_is(&mut self, is_wanted: impl Fn(&Kind) -> bool) -> Result<bool, Fault> {
        Ok(is_wanted(&self.scan.peek()?.kind))
    }

    /// Takes the next token if it is of this kind.
    fn take(&mut self, kind: Kind) -> Result<bool, Fault> {
        let is_there = self.scan.peek()?.kind == kind;
        if is_there {
            self.scan.next()?;
        }
        Ok(is_there)
    }

    fn document(&mut self) -> Result<(), Fault> {
        while self.take(Kind::DocumentEnd)? {}
        if self.next_is(|kind| *kind == Kind::StreamEnd)? {
            return Ok(());
        }
        let start = self.document_start()?;
        self.root(start)?;
        // Only one document may be there.
        let mut is_ended = false;
        while self.take(Kind::DocumentEnd)? {
            is_ended = true;
        }
        if self.next_is(|kind| *kind == Kind::StreamEnd)? {
            return Ok(());
        }
        if !is_ended {
            if self.next_is(is_directive)? {
                return self.fail("missing explicit document end marker before directive");
            }
            if !self.next_is(|kind| *kind == Kind::DocumentStart)? {
                return self.fail("did not find expected <document start>");
            }
        }
        self.anchors.clear();
        let start = self.document_start()?;
        let place = self.nodes.len();
        let result = self.root(start);
        let Some(second) = self.nodes.get(place) else {
            return result;
        };
        let why = "multiple YAML documents detected; use from_str_multiple or from_str_multiple_with_options";
        let fault = Fault::new(second.at, why);
        self.nodes.truncate(place);
        Err(fault)
    }

    /// Reads the root. Without one, its place is after the `---`.
    fn root(&mut self, start: Option<Mark>) -> Result<(), Fault> {
        match start {
            Some(end) if self.next_is(ends_document)? => self.missing(end),
            _ => self.node(true, false),
        }
    }

    /// Reads directives and `---`. The answer is the end of the `---`.
    fn document_start(&mut self) -> Result<Option<Mark>, Fault> {
        self.prefixes.clear();
        let mut has_version = false;
        while self.next_is(is_directive)? {
            let Token { kind, at, .. } = self.scan.next()?;
            match kind {
                Kind::Version(_) if has_version => {
                    return Err(Fault::new(at, "duplicate version directive"));
                }
                Kind::Version(false) => {
                    return Err(Fault::new(at, "unsupported YAML major version"));
                }
                Kind::Version(true) => has_version = true,
                Kind::TagPrefix(handle, prefix) => {
                    if self.prefixes.insert(handle, prefix).is_some() {
                        let why = "the TAG directive must only be given at most once per handle in the same document";
                        return Err(Fault::new(at, why));
                    }
                }
                _ => {}
            }
            if !self.next_is(|kind| is_directive(kind) || *kind == Kind::DocumentStart)? {
                return self.fail("did not find expected <document start>");
            }
        }
        Ok(match self.next_is(|kind| *kind == Kind::DocumentStart)? {
            true => Some(self.scan.next()?.end),
            false => None,
        })
    }

    /// Adds a node that is not written.
    fn missing(&mut self, at: Mark) -> Result<(), Fault> {
        let content = Content::Scalar {
            text: "~".into(),
            is_plain: true,
        };
        self.push(at, Tag::None, "", content)
    }

    /// Adds a node, and refuses a tag for another kind of node. `source` is how
    /// the tag is written.
    fn push(
        &mut self,
        at: Mark,
        tag: Tag<'a>,
        source: &str,
        content: Content<'a>,
    ) -> Result<(), Fault> {
        let fits = match (&tag, &content) {
            (Tag::None | Tag::NonSpecific | Tag::Custom(_), _) => true,
            (Tag::Sequence, Content::Sequence { .. }) => true,
            (Tag::Mapping, Content::Mapping { .. }) => true,
            (Tag::Sequence | Tag::Mapping, _) => false,
            (_, content) => matches!(content, Content::Scalar { .. }),
        };
        if fits {
            self.nodes.push(Node { at, tag, content });
            return Ok(());
        }
        let why = match tag {
            Tag::Include => {
                "!include currently only supports the scalar form: !include <path>".to_owned()
            }
            _ => format!("unsupported tag `{source}`"),
        };
        Err(Fault::new(at, why))
    }

    /// Reads one node. `in_block` allows block collections, and `indentless` a
    /// sequence at the column of its key.
    fn node(&mut self, in_block: bool, indentless: bool) -> Result<(), Fault> {
        let mut has_anchor = false;
        let mut tag = Tag::None;
        // How the tag is written, for errors.
        let mut source = "";
        let mut properties_end = None;
        loop {
            let is_property = match self.scan.peek()?.kind {
                Kind::Alias(_) => properties_end.is_none(),
                Kind::Anchor(_) => !has_anchor,
                Kind::Tag { .. } => tag == Tag::None,
                _ => false,
            };
            if !is_property {
                break;
            }
            let Token { kind, at, end } = self.scan.next()?;
            match kind {
                Kind::Alias(name) => {
                    let Some(place) = self.anchors.get(name) else {
                        return Err(Fault::new(at, "alias references unknown anchor"));
                    };
                    let content = Content::Alias(*place);
                    return self.push(at, tag, source, content);
                }
                Kind::Anchor(name) => {
                    self.anchors.insert(name, self.nodes.len());
                    has_anchor = true;
                }
                Kind::Tag {
                    handle,
                    name,
                    source: written,
                } => {
                    tag = self.tag(handle, name, at)?;
                    source = written;
                }
                _ => unreachable!("peek showed a property"),
            }
            properties_end = Some(end);
        }

        let Token { kind, at, .. } = self.scan.peek()?;
        let at = *at;
        let is_indentless = *kind == Kind::BlockEntry;
        let (is_mapping, in_flow) = match kind {
            Kind::Scalar { .. } => {
                let Kind::Scalar { text, is_plain } = self.scan.next()?.kind else {
                    unreachable!("peek showed a scalar")
                };
                return self.push(at, tag, source, Content::Scalar { text, is_plain });
            }
            Kind::BlockEntry if indentless => (false, false),
            Kind::BlockSequenceStart if in_block => (false, false),
            Kind::BlockMappingStart if in_block => (true, false),
            Kind::FlowSequenceStart => (false, true),
            Kind::FlowMappingStart => (true, true),
            _ => {
                if let Some(end) = properties_end {
                    let content = Content::Scalar {
                        text: if tag == Tag::None { "~" } else { "" }.into(),
                        is_plain: true,
                    };
                    return self.push(end, tag, source, content);
                }
                return self.fail(match (in_block, indentless) {
                    (false, _) => "unexpected EOF while parsing an implicit flow mapping",
                    (true, true) => "unexpected EOF while parsing a block mapping",
                    (true, false) => "unexpected EOF while parsing a block sequence",
                });
            }
        };
        let place = self.open(at, tag, source, is_mapping)?;
        if !is_indentless {
            self.scan.next()?;
        }
        match (is_mapping, in_flow) {
            (true, true) => self.flow_entries()?,
            (true, false) => self.block_entries()?,
            (false, true) => self.flow_items()?,
            (false, false) => self.block_items(is_indentless)?,
        }
        self.close(place);
        Ok(())
    }

    /// Starts a collection. The answer is its place.
    fn open(
        &mut self,
        at: Mark,
        tag: Tag<'a>,
        source: &str,
        is_mapping: bool,
    ) -> Result<usize, Fault> {
        if self.depth == DEPTH_MAX {
            return Err(Fault::new(at, "budget breached: Depth { depth: 65 }"));
        }
        self.depth += 1;
        let content = if is_mapping {
            Content::Mapping { end: None }
        } else {
            Content::Sequence { end: None }
        };
        self.push(at, tag, source, content)?;
        Ok(self.nodes.len() - 1)
    }

    fn close(&mut self, place: usize) {
        self.depth -= 1;
        let after = self.nodes.len();
        if let Content::Sequence { end } | Content::Mapping { end } = &mut self.nodes[place].content
        {
            *end = Some(after);
        }
    }

    /// What a tag means after its handle is replaced.
    fn tag(&self, handle: &str, text: Cow<'a, str>, at: Mark) -> Result<Tag<'a>, Fault> {
        let prefix = match self.prefixes.get(handle) {
            _ if handle.is_empty() => "",
            Some(prefix) => prefix,
            None if handle == "!!" => YAML_PREFIX,
            None if handle == "!" => "!",
            None => return Err(Fault::new(at, "the handle wasn't declared")),
        };
        let whole = if prefix.is_empty() {
            text
        } else {
            [prefix, &text].concat().into()
        };
        Ok(Tag::of(whole))
    }

    // ----- collections ------------------------------------------------------

    fn block_items(&mut self, indentless: bool) -> Result<(), Fault> {
        while self.take(Kind::BlockEntry)? {
            let is_empty = self.next_is(|kind| match kind {
                Kind::BlockEntry | Kind::BlockEnd => true,
                Kind::Key | Kind::Value => indentless,
                _ => false,
            })?;
            if is_empty {
                let at = self.scan.peek()?.at;
                self.missing(at)?;
            } else {
                self.node(true, false)?;
            }
        }
        if !indentless && !self.take(Kind::BlockEnd)? {
            return self
                .fail("while parsing a block collection, did not find expected '-' indicator");
        }
        Ok(())
    }

    fn block_entries(&mut self) -> Result<(), Fault> {
        let ends = |kind: &Kind| matches!(kind, Kind::Key | Kind::Value | Kind::BlockEnd);
        while !self.take(Kind::BlockEnd)? {
            if !self.take(Kind::Key)? && !self.next_is(|kind| *kind == Kind::Value)? {
                return self.fail("while parsing a block mapping, did not find expected key");
            }
            self.node_unless(true, ends)?;
            self.value(true, ends)?;
        }
        Ok(())
    }

    /// Goes past the comma before the next part of a flow collection. The
    /// answer is whether the collection ended.
    fn ends_flow(&mut self, is_first: bool, end: Kind, why: &'static str) -> Result<bool, Fault> {
        if self.take(end.clone())? {
            return Ok(true);
        }
        if is_first {
            return Ok(false);
        }
        if !self.take(Kind::FlowEntry)? {
            return self.fail(why);
        }
        self.take(end)
    }

    fn flow_items(&mut self) -> Result<(), Fault> {
        let why = "while parsing a flow sequence, expected ',' or ']'";
        let ends = |kind: &Kind| matches!(kind, Kind::FlowEntry | Kind::FlowSequenceEnd);
        let mut is_first = true;
        while !self.ends_flow(is_first, Kind::FlowSequenceEnd, why)? {
            is_first = false;
            let at = self.scan.peek()?.at;
            if !self.take(Kind::Key)? {
                self.node(false, false)?;
                continue;
            }
            // A `? key: value` without braces.
            let place = self.open(at, Tag::None, "", true)?;
            self.node_unless(false, ends)?;
            self.value(false, ends)?;
            self.close(place);
        }
        Ok(())
    }

    fn flow_entries(&mut self) -> Result<(), Fault> {
        let why = "while parsing a flow mapping, did not find expected ',' or '}'";
        let ends = |kind: &Kind| matches!(kind, Kind::FlowEntry | Kind::FlowMappingEnd);
        let mut is_first = true;
        while !self.ends_flow(is_first, Kind::FlowMappingEnd, why)? {
            is_first = false;
            let is_marked = self.take(Kind::Key)?;
            let has_value = self.next_is(|kind| *kind == Kind::Value)?;
            if is_marked || has_value {
                self.node_unless(false, |kind| ends(kind) || *kind == Kind::Value)?;
            } else {
                self.node(false, false)?;
            }
            // A text without a `?` or a `:` is a key alone, such as `{a, b}`.
            if is_marked || has_value {
                self.value(false, ends)?;
            } else {
                self.node_unless(false, |_| true)?;
            }
        }
        Ok(())
    }

    /// Reads a node, or adds a missing one where a token `ends` it.
    fn node_unless(&mut self, in_block: bool, ends: impl Fn(&Kind) -> bool) -> Result<(), Fault> {
        let Token { kind, at, .. } = self.scan.peek()?;
        if ends(kind) {
            let at = *at;
            self.missing(at)
        } else {
            self.node(in_block, in_block)
        }
    }

    /// Reads what follows a key: a `:` and a node, or nothing.
    fn value(&mut self, in_block: bool, ends: impl Fn(&Kind) -> bool) -> Result<(), Fault> {
        let is_there = self.take(Kind::Value)?;
        self.node_unless(in_block, |kind| !is_there || ends(kind))
    }
}

fn is_directive(kind: &Kind) -> bool {
    matches!(
        kind,
        Kind::Version(_) | Kind::TagPrefix(..) | Kind::Reserved
    )
}

fn ends_document(kind: &Kind) -> bool {
    is_directive(kind)
        || matches!(
            kind,
            Kind::DocumentStart | Kind::DocumentEnd | Kind::StreamEnd
        )
}

const YAML_PREFIX: &str = "tag:yaml.org,2002:";

impl<'a> Tag<'a> {
    fn of(whole: Cow<'a, str>) -> Self {
        let core = |name: &str| match name {
            "str" => Some(Self::Text),
            "int" => Some(Self::Int),
            "float" => Some(Self::Float),
            "bool" => Some(Self::Bool),
            "null" => Some(Self::Null),
            "seq" => Some(Self::Sequence),
            "map" => Some(Self::Mapping),
            _ => None,
        };
        let named = |name: &str| match name {
            "timestamp" => Some(Self::Timestamp),
            "binary" => Some(Self::Binary),
            "time" | "degrees" | "radians" => Some(Self::Angle),
            _ if name == "include" || name.starts_with("include#") => Some(Self::Include),
            _ => core(name),
        };
        let known = if let Some(name) = whole.strip_prefix(YAML_PREFIX) {
            match name {
                "merge" => Some(Self::Merge),
                "value" => Some(Self::Value),
                _ => named(name.strip_prefix('!').unwrap_or(name)),
            }
        } else if let Some(name) = whole.strip_prefix('!') {
            match name {
                "" | "!" => Some(Self::NonSpecific),
                "!timestamp" => Some(Self::Timestamp),
                "!binary" => Some(Self::Binary),
                _ => name.strip_prefix('!').map_or_else(|| named(name), core),
            }
        } else {
            None
        };
        known.unwrap_or(Self::Custom(whole))
    }

    /// Whether it is a custom tag with a simple name, such as `!name`, which
    /// makes a value more than its text.
    pub fn is_name(&self) -> bool {
        let Self::Custom(whole) = self else {
            return false;
        };
        let name = whole.strip_prefix(YAML_PREFIX).unwrap_or(whole);
        let name = name.trim_start_matches('!');
        !name.is_empty() && !name.contains([':', '!'])
    }
}
