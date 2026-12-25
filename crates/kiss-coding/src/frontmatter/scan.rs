//! The first half of the YAML reader: text to tokens.
//!
//! This follows the scanner of the crate `granit-parser` step by step, because
//! it decides which sloppy headers still work, and because users see its error
//! texts with their positions.

use std::borrow::Cow;
use std::collections::VecDeque;
use std::fmt::{self, Write as _};

/// A position in the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mark {
    /// The number of characters before it.
    index: usize,
    /// Counted from 1.
    line: usize,
    /// Counted from 0.
    column: usize,
}

/// Why a header cannot be read.
#[derive(Debug, Clone)]
pub struct Fault {
    why: Cow<'static, str>,
    at: Mark,
}

impl Fault {
    pub fn new(at: Mark, why: impl Into<Cow<'static, str>>) -> Self {
        Self {
            why: why.into(),
            at,
        }
    }
}

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // A part of the header in it can have characters that move the cursor.
        for c in self.why.chars() {
            if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') {
                write!(f, "{}", c.escape_debug())?;
            } else {
                f.write_char(c)?;
            }
        }
        let Mark { line, column, .. } = self.at;
        write!(f, " at line {line}, column {}", column + 1)
    }
}

fn fail<T>(at: Mark, why: impl Into<Cow<'static, str>>) -> Result<T, Fault> {
    Err(Fault::new(at, why))
}

#[derive(Debug, Clone, PartialEq)]
pub enum Kind<'a> {
    StreamEnd,
    /// `%YAML`, and whether its major version is 1.
    Version(bool),
    /// `%TAG`: a handle and the prefix that it stands for.
    TagPrefix(&'a str, Cow<'a, str>),
    /// Another directive, which has no effect.
    Reserved,
    DocumentStart,
    DocumentEnd,
    BlockSequenceStart,
    BlockMappingStart,
    BlockEnd,
    FlowSequenceStart,
    FlowSequenceEnd,
    FlowMappingStart,
    FlowMappingEnd,
    BlockEntry,
    FlowEntry,
    Key,
    Value,
    Alias(&'a str),
    Anchor(&'a str),
    Tag {
        /// Such as `!!`. `!<x>` has none.
        handle: &'a str,
        /// What follows the handle.
        name: Cow<'a, str>,
        source: &'a str,
    },
    Scalar {
        text: Cow<'a, str>,
        /// Without quotes, and no block after `|` or `>`.
        is_plain: bool,
    },
}

#[derive(Debug)]
pub struct Token<'a> {
    pub kind: Kind<'a>,
    pub at: Mark,
    /// Where the scanner was after an anchor or a tag.
    pub end: Mark,
}

/// A place where a mapping key can turn out to have started.
#[derive(Clone, Copy)]
struct SimpleKey {
    /// Without its `:` the text is wrong.
    is_required: bool,
    /// The number of the token at that place.
    token: usize,
    at: Mark,
}

/// An open block collection.
struct Block {
    /// The column of the collection around it.
    outer: isize,
    /// It ends with a token. One without is only a deeper column.
    has_end: bool,
}

/// An open `[` or `{`.
struct Flow {
    bracket: u8,
    at: Mark,
    /// A `key: value` pair has started.
    in_pair: bool,
    /// That pair is a mapping without braces of its own, as in `[a: b]`.
    is_bare_pair: bool,
}

/// The longest key that works without a `?`.
const SIMPLE_KEY_MAX: usize = 1024;
const NESTING_MAX: usize = 255;
const BYTE_ORDER_MARK: char = '\u{feff}';

pub struct Scanner<'a> {
    text: &'a str,
    /// The byte offset of `mark`.
    offset: usize,
    mark: Mark,
    tokens: VecDeque<Token<'a>>,
    /// How many tokens have left `tokens`.
    taken: usize,
    /// Whether a key can start here.
    allows_key: bool,
    /// The possible key of the block, and of each open bracket.
    keys: Vec<Option<SimpleKey>>,
    /// The column of the current block.
    indent: isize,
    blocks: Vec<Block>,
    flows: Vec<Flow>,
    /// Only white space came before on this line.
    at_line_start: bool,
    /// Where a `:` follows a quoted text or a bracket without a space.
    adjacent_value: Option<usize>,
    /// A byte order mark can stand here.
    allows_prefix: bool,
    /// Where a comment ended a plain scalar.
    cut_by_comment: Option<Mark>,
}

fn is_blank(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t')
}

fn is_break(byte: u8) -> bool {
    matches!(byte, b'\n' | b'\r')
}

fn is_space_or_end(byte: u8) -> bool {
    is_blank(byte) || is_break(byte) || byte == 0
}

fn is_flow(byte: u8) -> bool {
    matches!(byte, b',' | b'[' | b']' | b'{' | b'}')
}

/// Whether `byte` can be in the handle of a tag.
fn is_name(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-')
}

fn is_uri(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"-#;/?:@&=+$,_.!~*'()[]%".contains(&byte)
}

fn is_tag(byte: u8) -> bool {
    is_uri(byte) && !is_flow(byte) && byte != b'!'
}

fn is_printable(c: char) -> bool {
    match c {
        '\t' | '\n' | '\r' | '\u{85}' => true,
        '\u{fffe}' | '\u{ffff}' => false,
        _ => !c.is_control(),
    }
}

fn check_text(text: &str, at: Mark) -> Result<(), Fault> {
    match text.chars().find(|c| !is_printable(*c)) {
        Some(c) => fail(at, unexpected(c)),
        None => Ok(()),
    }
}

fn unexpected(c: char) -> String {
    if c.is_ascii_graphic() {
        format!("unexpected character: `{c}'")
    } else {
        format!("unexpected character: `{}'", c.escape_unicode())
    }
}

/// Adds what line breaks inside of a text stand for: one is a space, and more
/// are one less.
fn fold(out: &mut String, breaks: usize) {
    if breaks == 1 {
        out.push(' ');
    }
    out.extend(std::iter::repeat_n('\n', breaks.saturating_sub(1)));
}

impl<'a> Scanner<'a> {
    pub fn new(text: &'a str) -> Self {
        Self {
            text,
            offset: 0,
            mark: Mark {
                index: 0,
                line: 1,
                column: 0,
            },
            tokens: VecDeque::new(),
            taken: 0,
            allows_key: true,
            keys: vec![None],
            indent: -1,
            blocks: Vec::new(),
            flows: Vec::new(),
            at_line_start: true,
            adjacent_value: None,
            allows_prefix: true,
            cut_by_comment: None,
        }
    }

    /// The next token.
    pub fn peek(&mut self) -> Result<&Token<'a>, Fault> {
        while self.needs_more()? {
            self.fetch()?;
        }
        Ok(&self.tokens[0])
    }

    /// Takes the next token.
    pub fn next(&mut self) -> Result<Token<'a>, Fault> {
        self.peek()?;
        self.taken += 1;
        Ok(self.tokens.pop_front().expect("peek leaves a token"))
    }

    /// Whether the first token can still change: a later `:` puts a key before
    /// the token where the key started.
    fn needs_more(&mut self) -> Result<bool, Fault> {
        if self.tokens.is_empty() {
            return Ok(true);
        }
        self.drop_stale_keys()?;
        let first_key = self.keys.iter().flatten().next();
        let may_change = first_key.is_some_and(|key| key.token == self.taken);
        let last = self.tokens.back().map(|token| &token.kind);
        let is_marker = matches!(last, Some(Kind::DocumentEnd | Kind::DocumentStart));
        Ok(may_change && !is_marker)
    }

    // ----- characters -------------------------------------------------------

    /// The byte `ahead` places after the current one, or 0 at the end.
    fn byte(&self, ahead: usize) -> u8 {
        let bytes = self.text.as_bytes();
        bytes.get(self.offset + ahead).copied().unwrap_or(0)
    }

    fn at_end(&self) -> bool {
        self.offset >= self.text.len()
    }

    /// Whether the line ends here. A NUL ends it too, and is refused as the
    /// next token.
    fn at_line_end(&self) -> bool {
        is_break(self.byte(0)) || self.byte(0) == 0
    }

    fn column(&self) -> isize {
        self.mark.column as isize
    }

    fn char(&self) -> Option<char> {
        self.text[self.offset..].chars().next()
    }

    /// Goes past one character that is no line break.
    fn skip(&mut self) {
        self.offset += self.char().map_or(0, char::len_utf8);
        self.mark.index += 1;
        self.mark.column += 1;
    }

    /// [`Self::skip`] for a character that is no white space.
    fn skip_solid(&mut self) {
        self.skip();
        self.at_line_start = false;
    }

    /// Whether the current character can be in the name of an anchor or of a
    /// directive.
    fn at_word(&self) -> bool {
        let is_part = |c| is_printable(c) && c != BYTE_ORDER_MARK;
        !is_space_or_end(self.byte(0)) && self.char().is_some_and(is_part)
    }

    fn skip_solid_while(&mut self, is_part: impl Fn(&Self) -> bool) -> &'a str {
        let start = self.offset;
        while !self.at_end() && is_part(self) {
            self.skip_solid();
        }
        &self.text[start..self.offset]
    }

    fn skip_blanks(&mut self) {
        while is_blank(self.byte(0)) {
            self.skip();
        }
    }

    fn skip_break(&mut self) {
        let length = if self.text[self.offset..].starts_with("\r\n") {
            2
        } else {
            1
        };
        self.offset += length;
        self.mark.index += length;
        self.mark.line += 1;
        self.mark.column = 0;
        self.at_line_start = true;
    }

    fn check_char(&self) -> Result<(), Fault> {
        match self.char() {
            Some(c) if !is_printable(c) => fail(self.mark, unexpected(c)),
            _ => Ok(()),
        }
    }

    fn skip_comment(&mut self) -> Result<(), Fault> {
        while !self.at_end() && !is_break(self.byte(0)) {
            self.check_char()?;
            self.skip();
        }
        Ok(())
    }

    /// Goes past blanks and a comment to the end of the line. The answer is
    /// whether there were tabs.
    fn skip_line_rest(&mut self) -> Result<bool, Fault> {
        let start = self.offset;
        self.skip_blanks();
        let has_tabs = self.text[start..self.offset].contains('\t');
        if self.byte(0) == b'#' {
            if self.offset == start {
                let why = "comments must be separated from other tokens by whitespace";
                return fail(self.mark, why);
            }
            self.skip_comment()?;
        }
        Ok(has_tabs)
    }

    /// Goes past white space to the next token, or to the end of a comment,
    /// which the answer tells.
    fn skip_to_token(&mut self) -> Result<bool, Fault> {
        let in_block = self.flows.is_empty();
        while !self.at_end() {
            match self.byte(0) {
                b' ' => self.skip(),
                b'\t' => {
                    let is_indent = !self.blocks.is_empty()
                        && self.at_line_start
                        && self.column() < self.indent;
                    if is_indent {
                        self.skip_blanks();
                        if !self.at_line_end() && self.byte(0) != b'#' {
                            let why = "tabs disallowed within this context (block indentation)";
                            return fail(self.mark, why);
                        }
                    } else {
                        self.skip();
                    }
                }
                b'\n' | b'\r' => {
                    self.skip_break();
                    self.allows_key |= in_block;
                }
                b'#' => {
                    self.skip_comment()?;
                    if !self.at_end() {
                        self.skip_break();
                        self.allows_key |= in_block;
                    }
                    return Ok(true);
                }
                _ if self.allows_prefix
                    && in_block
                    && self.mark.column == 0
                    && self.char() == Some(BYTE_ORDER_MARK) =>
                {
                    self.offset += BYTE_ORDER_MARK.len_utf8();
                    self.mark.index += 1;
                }
                _ => break,
            }
        }
        if let Some(at) = self.cut_by_comment.take()
            && in_block
            && self.mark.line == at.line + 1
            && self.column() > self.indent
            && !self.at_end()
            && !self.at_document_marker()
            && self.can_be_plain()
        {
            return fail(at, "comment intercepting the multiline text");
        }
        Ok(false)
    }

    /// Whether `---` or `...` stands here.
    fn at_document_marker(&self) -> bool {
        let rest = &self.text[self.offset..];
        (rest.starts_with("---") || rest.starts_with("...")) && is_space_or_end(self.byte(3))
    }

    /// Whether a plain scalar can go on with the current character.
    fn can_be_plain(&self) -> bool {
        let in_flow = !self.flows.is_empty();
        match (self.byte(0), self.byte(1)) {
            (b':', next) => !is_space_or_end(next) && !(in_flow && is_flow(next)),
            (byte, _) => !(in_flow && is_flow(byte)),
        }
    }

    // ----- keys and blocks --------------------------------------------------

    fn insert(&mut self, place: usize, kind: Kind<'a>, at: Mark) {
        let end = self.mark;
        self.tokens.insert(place, Token { kind, at, end });
    }

    fn push(&mut self, kind: Kind<'a>, at: Mark) {
        self.insert(self.tokens.len(), kind, at);
    }

    /// Adds a scalar at `place` in `tokens`. The end of its block can be there
    /// already.
    fn insert_scalar(&mut self, place: usize, text: Cow<'a, str>, is_plain: bool, at: Mark) {
        self.insert(place, Kind::Scalar { text, is_plain }, at);
    }

    fn missing_colon<T>(key: SimpleKey) -> Result<T, Fault> {
        fail(key.at, "simple key expected ':'")
    }

    /// A key must be short and on one line.
    fn drop_stale_keys(&mut self) -> Result<(), Fault> {
        for key in &mut self.keys {
            let Some(found) = *key else { continue };
            let is_old_line = self.flows.is_empty() && found.at.line < self.mark.line;
            if !is_old_line && self.mark.index - found.at.index <= SIMPLE_KEY_MAX {
                break;
            }
            if found.is_required {
                return Self::missing_colon(found);
            }
            *key = None;
        }
        Ok(())
    }

    /// Notes that a key can start here.
    fn save_key(&mut self) {
        if !self.allows_key {
            return;
        }
        let is_required = self.flows.is_empty()
            && self.indent == self.column()
            && self.blocks.last().is_some_and(|block| block.has_end);
        let key = SimpleKey {
            is_required,
            token: self.taken + self.tokens.len(),
            at: self.mark,
        };
        *self.current_key() = Some(key);
    }

    fn current_key(&mut self) -> &mut Option<SimpleKey> {
        self.keys
            .last_mut()
            .expect("the block has a place for a key")
    }

    fn remove_key(&mut self) -> Result<(), Fault> {
        match self.current_key().take() {
            Some(key) if key.is_required => Self::missing_colon(key),
            _ => Ok(()),
        }
    }

    /// Starts a block collection when `column` is deeper than the current one.
    /// Its first token goes to `place` in `tokens`.
    fn open_block(
        &mut self,
        column: usize,
        place: usize,
        kind: Kind<'a>,
        at: Mark,
    ) -> Result<(), Fault> {
        if !self.flows.is_empty() {
            return Ok(());
        }
        let column = column as isize;
        if self.indent <= column
            && let Some(block) = self.blocks.pop_if(|block| !block.has_end)
        {
            self.indent = block.outer;
        }
        if self.indent >= column {
            return Ok(());
        }
        if self.blocks.len() >= NESTING_MAX {
            return fail(at, "recursion limit exceeded");
        }
        self.blocks.push(Block {
            outer: self.indent,
            has_end: true,
        });
        self.indent = column;
        self.insert(place, kind, at);
        Ok(())
    }

    /// Ends the blocks that are deeper than `column`.
    fn close_blocks(&mut self, column: isize) {
        if !self.flows.is_empty() {
            return;
        }
        while self.indent > column
            && let Some(block) = self.blocks.pop()
        {
            self.indent = block.outer;
            if block.has_end {
                self.push(Kind::BlockEnd, self.mark);
            }
        }
    }

    /// What follows an indicator must be one column deeper than its block.
    fn deepen(&mut self) {
        if self.flows.is_empty() && self.blocks.last().is_some_and(|block| block.has_end) {
            self.blocks.push(Block {
                outer: self.indent,
                has_end: false,
            });
            self.indent += 1;
        }
    }

    /// Takes back [`Self::deepen`].
    fn undo_deepen(&mut self) {
        while let Some(block) = self.blocks.pop_if(|block| !block.has_end) {
            self.indent = block.outer;
        }
    }

    // ----- tokens -----------------------------------------------------------

    fn fetch(&mut self) -> Result<(), Fault> {
        while self.skip_to_token()? {
            // After a comment the tokens that are there can be enough.
            if !self.tokens.is_empty() {
                return Ok(());
            }
        }
        self.drop_stale_keys()?;
        self.close_blocks(self.column());
        let at = self.mark;
        if self.at_end() {
            return self.fetch_end();
        }
        self.check_char()?;
        let byte = self.byte(0);
        if at.column == 0 {
            if byte == b'%' {
                return self.fetch_directive();
            }
            if self.at_document_marker() {
                return self.fetch_document_marker(byte == b'.');
            }
        }
        self.allows_prefix = false;
        let next = self.byte(1);
        let in_flow = !self.flows.is_empty();
        match byte {
            b'[' | b'{' => self.fetch_open(byte),
            b']' | b'}' => self.fetch_close(byte),
            b',' => {
                self.remove_key()?;
                self.allows_key = true;
                self.end_pair();
                self.skip_solid();
                self.push(Kind::FlowEntry, at);
                self.skip_line_rest()?;
                Ok(())
            }
            b'-' if is_space_or_end(next) => self.fetch_block_entry(),
            b'?' if is_space_or_end(next) => self.fetch_key(),
            b':' if is_space_or_end(next) => self.fetch_value(),
            b':' if in_flow && self.adjacent_value == Some(at.index) => self.fetch_value(),
            b':' if in_flow && matches!(next, b'[' | b'{') => {
                fail(at, "':' may not precede any of `[{` in flow mapping")
            }
            b':' if in_flow && is_flow(next) => self.fetch_value(),
            b'*' | b'&' => self.fetch_anchor(byte == b'*'),
            b'!' => self.fetch_tag(),
            b'|' | b'>' if !in_flow => self.fetch_block_scalar(byte == b'|'),
            b'\'' | b'"' => self.fetch_quoted(byte),
            b'|' | b'>' | b'%' | b'@' | b'`' => fail(at, unexpected(byte.into())),
            _ if self.char() == Some(BYTE_ORDER_MARK) => {
                fail(at, "a BOM must not appear inside a document")
            }
            _ => self.fetch_plain(),
        }
    }

    fn unclosed<T>(flow: &Flow) -> Result<T, Fault> {
        let bracket = char::from(flow.bracket);
        fail(flow.at, format!("unclosed bracket '{bracket}'"))
    }

    fn fetch_end(&mut self) -> Result<(), Fault> {
        if let Some(flow) = self.flows.last() {
            return Self::unclosed(flow);
        }
        if let Some(key) = self.keys.iter().flatten().find(|key| key.is_required) {
            return Self::missing_colon(*key);
        }
        self.close_blocks(-1);
        self.keys = vec![None];
        self.allows_key = false;
        self.push(Kind::StreamEnd, self.mark);
        Ok(())
    }

    fn fetch_document_marker(&mut self, is_end: bool) -> Result<(), Fault> {
        if let Some(flow) = self.flows.last() {
            return Self::unclosed(flow);
        }
        let at = self.mark;
        self.close_blocks(-1);
        self.remove_key()?;
        self.allows_key = false;
        for _ in 0..3 {
            self.skip_solid();
        }
        self.allows_prefix = is_end;
        if !is_end {
            self.push(Kind::DocumentStart, at);
            return Ok(());
        }
        self.push(Kind::DocumentEnd, at);
        self.skip_line_rest()?;
        if self.at_line_end() {
            Ok(())
        } else {
            fail(self.mark, "invalid content after document end marker")
        }
    }

    fn fetch_directive(&mut self) -> Result<(), Fault> {
        self.close_blocks(-1);
        self.remove_key()?;
        self.allows_key = false;
        let at = self.mark;
        self.skip_solid();
        let name_at = self.mark;
        let name = self.skip_solid_while(Self::at_word);
        if name.is_empty() {
            let why = "while scanning a directive, could not find expected directive name";
            return fail(name_at, why);
        }
        if !is_space_or_end(self.byte(0)) {
            let why = "while scanning a directive, found unexpected non-alphabetical character";
            return fail(name_at, why);
        }
        let kind = match name {
            "YAML" => {
                self.skip_blanks();
                Kind::Version(self.skip_version(at)?)
            }
            "TAG" => {
                self.skip_blanks();
                self.tag_prefix(at)?
            }
            _ => {
                // A `#` starts a comment only after a space.
                while is_blank(self.byte(0)) {
                    self.skip_line_rest()?;
                    self.skip_solid_while(Self::at_word);
                }
                Kind::Reserved
            }
        };
        self.skip_line_rest()?;
        if !self.at_line_end() {
            let why = "while scanning a directive, did not find expected comment or line break";
            return fail(at, why);
        }
        self.push(kind, at);
        if is_break(self.byte(0)) {
            self.skip_break();
        }
        Ok(())
    }

    /// Reads a handle and what it stands for.
    fn tag_prefix(&mut self, at: Mark) -> Result<Kind<'a>, Fault> {
        if self.byte(0) != b'!' {
            return fail(at, "while scanning a tag, did not find expected '!'");
        }
        let handle = self.tag_handle();
        if !handle.ends_with('!') {
            let why = "while parsing a tag directive, did not find expected '!'";
            return fail(at, why);
        }
        self.skip_blanks();
        if self.byte(0) != b'!' && !is_tag(self.byte(0)) {
            return fail(at, "invalid global tag character");
        }
        let prefix = self.tag_text(at, is_uri)?;
        if !is_space_or_end(self.byte(0)) {
            let why = "while scanning TAG, did not find expected whitespace or line break";
            return fail(at, why);
        }
        Ok(Kind::TagPrefix(handle, prefix))
    }

    /// Goes past two numbers with a dot between them. The answer is whether the
    /// first one is 1.
    fn skip_version(&mut self, at: Mark) -> Result<bool, Fault> {
        let mut is_known = false;
        for is_major in [true, false] {
            let digits = self.skip_solid_while(|scan| scan.byte(0).is_ascii_digit());
            if digits.is_empty() {
                let why = "while scanning a YAML directive, did not find expected version number";
                return fail(at, why);
            }
            if digits.len() > 9 {
                let why = "while scanning a YAML directive, found extremely long version number";
                return fail(at, why);
            }
            if is_major {
                is_known = digits.trim_start_matches('0') == "1";
                if self.byte(0) != b'.' {
                    let why = "while scanning a YAML directive, did not find expected digit or '.' character";
                    return fail(at, why);
                }
                self.skip_solid();
            }
        }
        Ok(is_known)
    }

    fn fetch_anchor(&mut self, is_alias: bool) -> Result<(), Fault> {
        self.save_key();
        self.allows_key = false;
        let at = self.mark;
        self.skip_solid();
        let name = self.skip_solid_while(|scan| scan.at_word() && !is_flow(scan.byte(0)));
        if name.is_empty() {
            let why = "while scanning an anchor or alias, did not find expected alphabetic or numeric character";
            return fail(at, why);
        }
        let kind = if is_alias {
            Kind::Alias(name)
        } else {
            Kind::Anchor(name)
        };
        self.push(kind, at);
        Ok(())
    }

    fn fetch_tag(&mut self) -> Result<(), Fault> {
        const NO_TEXT: &str = "while parsing a tag, did not find expected tag URI";
        self.save_key();
        self.allows_key = false;
        let at = self.mark;
        let start = self.offset;
        let (handle, name) = if self.byte(1) == b'<' {
            self.skip_solid();
            self.skip_solid();
            let text = self.tag_text(at, is_uri)?;
            if text.is_empty() {
                return fail(at, NO_TEXT);
            }
            if self.byte(0) != b'>' {
                let why = "while scanning a verbatim tag, did not find the expected '>'";
                return fail(at, why);
            }
            self.skip_solid();
            ("", text)
        } else {
            let handle = self.tag_handle();
            let text = self.tag_text(at, is_tag)?;
            match (handle, &*text) {
                // `!` alone.
                ("!", "") => ("", "!".into()),
                (_, "") if handle.ends_with('!') => return fail(at, NO_TEXT),
                _ if handle == "!" || handle.ends_with('!') => (handle, text),
                // `!name` is no handle but a tag of its own.
                (_, "") => ("!", handle[1..].into()),
                _ => ("!", [&handle[1..], &*text].concat().into()),
            }
        };
        let next = self.byte(0);
        let ends_in_flow = !self.flows.is_empty() && matches!(next, b',' | b']' | b'}');
        if !is_space_or_end(next) && !ends_in_flow {
            let why = "while scanning a tag, did not find expected whitespace or line break";
            return fail(at, why);
        }
        let source = &self.text[start..self.offset];
        let kind = Kind::Tag {
            handle,
            name,
            source,
        };
        self.push(kind, at);
        Ok(())
    }

    /// Reads `!`, `!!`, `!name!`, or the start of a tag like `!name`.
    fn tag_handle(&mut self) -> &'a str {
        let start = self.offset;
        self.skip_solid();
        self.skip_solid_while(|scan| is_name(scan.byte(0)));
        if self.byte(0) == b'!' {
            self.skip_solid();
        }
        &self.text[start..self.offset]
    }

    /// Reads the text of a tag, in which `%` escapes the bytes of a character.
    fn tag_text(&mut self, at: Mark, is_part: impl Fn(u8) -> bool) -> Result<Cow<'a, str>, Fault> {
        let mut text = Cow::Borrowed("");
        loop {
            let part = self.skip_solid_while(|scan| scan.byte(0) != b'%' && is_part(scan.byte(0)));
            if text.is_empty() {
                text = part.into();
            } else {
                text.to_mut().push_str(part);
            }
            if self.byte(0) != b'%' {
                return Ok(text);
            }
            text.to_mut().push(self.tag_escape(at)?);
        }
    }

    fn tag_escape(&mut self, at: Mark) -> Result<char, Fault> {
        let mut bytes = Vec::with_capacity(4);
        loop {
            let (high, low) = (char::from(self.byte(1)), char::from(self.byte(2)));
            let digits = high.to_digit(16).zip(low.to_digit(16));
            let Some((high, low)) = digits.filter(|_| self.byte(0) == b'%') else {
                return fail(at, "while parsing a tag, found an invalid escape sequence");
            };
            let byte = (high << 4 | low) as u8;
            if bytes.is_empty() && matches!(byte, 0x80..0xc0 | 0xf8..) {
                let why = "while parsing a tag, found an incorrect leading UTF-8 byte";
                return fail(at, why);
            }
            if !bytes.is_empty() && !matches!(byte, 0x80..0xc0) {
                let why = "while parsing a tag, found an incorrect trailing UTF-8 byte";
                return fail(at, why);
            }
            bytes.push(byte);
            for _ in 0..3 {
                self.skip_solid();
            }
            // The first byte tells the length.
            if bytes.len() >= (bytes[0].leading_ones() as usize).max(1) {
                break;
            }
        }
        match std::str::from_utf8(&bytes)
            .ok()
            .and_then(|text| text.chars().next())
        {
            Some(c) => Ok(c),
            None => fail(at, "while parsing a tag, found an invalid UTF-8 codepoint"),
        }
    }

    fn fetch_open(&mut self, bracket: u8) -> Result<(), Fault> {
        self.save_key();
        let at = self.mark;
        self.deepen();
        if self.flows.len() >= NESTING_MAX {
            return fail(at, "recursion limit exceeded");
        }
        self.flows.push(Flow {
            bracket,
            at,
            in_pair: bracket == b'{',
            is_bare_pair: false,
        });
        self.keys.push(None);
        self.allows_key = true;
        self.skip_solid();
        let kind = if bracket == b'[' {
            Kind::FlowSequenceStart
        } else {
            Kind::FlowMappingStart
        };
        self.push(kind, at);
        self.skip_line_rest()?;
        Ok(())
    }

    fn fetch_close(&mut self, bracket: u8) -> Result<(), Fault> {
        let at = self.mark;
        let is_sequence = bracket == b']';
        let Some(flow) = self.flows.last() else {
            return fail(at, "misplaced bracket");
        };
        if (flow.bracket == b'[') != is_sequence {
            let (open, close) = (char::from(flow.bracket), char::from(bracket));
            let why = format!("mismatched bracket '{open}' closed by '{close}'");
            return fail(flow.at, why);
        }
        self.remove_key()?;
        self.end_pair();
        self.flows.pop();
        self.keys.pop();
        self.allows_key = false;
        self.skip_solid();
        let kind = if is_sequence {
            Kind::FlowSequenceEnd
        } else {
            Kind::FlowMappingEnd
        };
        self.push(kind, at);
        self.skip_line_rest()?;
        if !self.flows.is_empty() {
            self.adjacent_value = Some(self.mark.index);
        }
        Ok(())
    }

    /// Ends a pair inside `[ ]`.
    fn end_pair(&mut self) {
        let mark = self.mark;
        if let Some(flow) = self.flows.last_mut()
            && flow.bracket == b'['
        {
            flow.in_pair = false;
            if std::mem::take(&mut flow.is_bare_pair) {
                self.push(Kind::FlowMappingEnd, mark);
            }
        }
    }

    fn fetch_block_entry(&mut self) -> Result<(), Fault> {
        let at = self.mark;
        if !self.flows.is_empty() {
            return fail(at, "\"-\" is only valid inside a block");
        }
        if !self.allows_key {
            let why = "block sequence entries are not allowed in this context";
            return fail(at, why);
        }
        self.skip_solid();
        self.open_block(at.column, self.tokens.len(), Kind::BlockSequenceStart, at)?;
        let has_tabs = self.skip_line_rest()?;
        if has_tabs && self.byte(0) == b'-' && is_space_or_end(self.byte(1)) {
            let why = "'-' must be followed by a valid YAML whitespace";
            return fail(self.mark, why);
        }
        if is_break(self.byte(0)) || is_flow(self.byte(0)) {
            self.deepen();
        }
        self.remove_key()?;
        self.allows_key = true;
        self.push(Kind::BlockEntry, self.mark);
        Ok(())
    }

    /// Reads a `?`.
    fn fetch_key(&mut self) -> Result<(), Fault> {
        let at = self.mark;
        if let Some(flow) = self.flows.last_mut() {
            flow.in_pair = true;
        } else if self.allows_key {
            self.open_block(at.column, self.tokens.len(), Kind::BlockMappingStart, at)?;
        } else {
            return fail(at, "mapping keys are not allowed in this context");
        }
        self.remove_key()?;
        self.allows_key = self.flows.is_empty();
        self.skip_solid();
        if self.flows.is_empty() {
            self.skip_after_key()?;
        }
        self.push(Kind::Key, at);
        Ok(())
    }

    /// Goes past the white space that has to follow a `?`.
    fn skip_after_key(&mut self) -> Result<(), Fault> {
        let start = self.offset;
        loop {
            match self.byte(0) {
                b' ' => self.skip(),
                b'\t' => {
                    let tab = self.mark;
                    if self.at_line_start && self.column() <= self.indent {
                        self.skip_blanks();
                        if !self.at_line_end() && self.byte(0) != b'#' {
                            return fail(tab, "tabs disallowed in this context");
                        }
                    } else {
                        self.skip();
                    }
                    self.allows_key = false;
                }
                b'\n' | b'\r' => {
                    self.skip_break();
                    self.allows_key = true;
                }
                b'#' => self.skip_comment()?,
                _ => break,
            }
        }
        if self.offset == start && !self.at_end() {
            return fail(self.mark, "expected whitespace");
        }
        Ok(())
    }

    /// Reads a `:`.
    fn fetch_value(&mut self) -> Result<(), Fault> {
        let at = self.mark;
        let is_bare_pair = match self.flows.last_mut() {
            Some(flow) if flow.bracket == b'[' && !flow.in_pair => {
                flow.is_bare_pair = true;
                true
            }
            _ => false,
        };
        self.skip_solid();
        let has_tabs = is_blank(self.byte(0)) && self.skip_line_rest()?;
        if let Some(key) = self.current_key().take() {
            let place = key.token - self.taken;
            self.check_key_place(key, place, is_bare_pair, at)?;
            self.insert(place, Kind::Key, key.at);
            if is_bare_pair {
                self.insert(place, Kind::FlowMappingStart, key.at);
            }
            self.open_block(key.at.column, place, Kind::BlockMappingStart, key.at)?;
            self.deepen();
            self.allows_key = false;
        } else {
            if is_bare_pair {
                self.push(Kind::FlowMappingStart, at);
            }
            let in_block = self.flows.is_empty();
            if in_block {
                if !self.allows_key {
                    return fail(at, "mapping values are not allowed in this context");
                }
                self.open_block(at.column, self.tokens.len(), Kind::BlockMappingStart, at)?;
            }
            self.deepen();
            self.allows_key = in_block && !has_tabs;
        }
        self.push(Kind::Value, at);
        Ok(())
    }

    /// Inside of brackets a key and its `:` can be on two lines, when both are
    /// deeper than the block around them.
    fn check_key_place(
        &self,
        key: SimpleKey,
        place: usize,
        is_bare_pair: bool,
        at: Mark,
    ) -> Result<(), Fault> {
        if self.flows.is_empty() || key.at.line == at.line {
            return Ok(());
        }
        let block = match self.blocks.last() {
            Some(block) if !block.has_end => block.outer,
            _ => self.indent,
        };
        let is_deep = |at: Mark| at.column as isize > block;
        let is_property = |kind: &Kind| matches!(kind, Kind::Anchor(_) | Kind::Tag { .. });
        let tokens = self.tokens.range(place..);
        let properties = tokens.clone().take_while(|token| is_property(&token.kind));
        let content = tokens.clone().find(|token| !is_property(&token.kind));
        let are_deep = properties.chain(content).all(|token| is_deep(token.at));
        if !is_deep(key.at) || !is_deep(at) || !are_deep || is_bare_pair {
            return fail(at, "illegal placement of ':' indicator");
        }
        Ok(())
    }

    /// Reads a text after `|` or `>`.
    fn fetch_block_scalar(&mut self, is_literal: bool) -> Result<(), Fault> {
        self.save_key();
        self.allows_key = true;
        let at = self.mark;
        let place = self.tokens.len();
        self.skip_solid();
        self.undo_deepen();
        // `+` keeps the line breaks at the end, and `-` drops them.
        let mut ending = None;
        let mut increment = 0;
        for _ in 0..2 {
            match self.byte(0) {
                sign @ (b'+' | b'-') if ending.is_none() => ending = Some(sign),
                b'0' if increment == 0 => {
                    let why =
                        "while scanning a block scalar, found an indentation indicator equal to 0";
                    return fail(at, why);
                }
                digit @ b'1'..=b'9' if increment == 0 => increment = usize::from(digit - b'0'),
                _ => break,
            }
            self.skip_solid();
        }
        self.skip_line_rest()?;
        self.check_char()?;
        if !self.at_line_end() {
            let why = "while scanning a block scalar, did not find expected comment or line break";
            return fail(at, why);
        }
        if !self.at_end() {
            self.skip_break();
        }
        self.check_char()?;
        if self.byte(0) == b'\t' {
            return fail(at, "a block scalar content cannot start with a tab");
        }
        let mut breaks = 0;
        let indent = if increment > 0 {
            let indent = self.indent.max(0) as usize + increment;
            breaks += self.skip_empty_lines(indent);
            indent
        } else {
            let mut deepest = 0;
            loop {
                while self.byte(0) == b' ' {
                    self.skip();
                }
                deepest = deepest.max(self.mark.column);
                if !is_break(self.byte(0)) {
                    break;
                }
                self.skip_break();
                breaks += 1;
            }
            deepest.max((self.indent + 1) as usize)
        };
        self.check_char()?;
        if self.at_end() {
            let breaks = match ending {
                Some(b'+') if self.mark.line == at.line => 0,
                Some(b'+') if breaks == 0 && self.mark.column > 0 => 1,
                Some(b'+') => breaks,
                _ => 0,
            };
            self.insert_scalar(place, "\n".repeat(breaks).into(), false, at);
            return Ok(());
        }
        let is_shallow = self.mark.column < indent && self.column() > self.indent;
        let ends_document = self.indent < 0
            && self.mark.column == 0
            && (self.at_document_marker() || self.byte(0) == b'#');
        if is_shallow && !ends_document {
            return fail(self.mark, "wrongly indented line in block scalar");
        }

        let start = self.mark;
        let mut out = String::new();
        let mut after_line = false;
        let mut after_blank = false;
        while self.mark.column == indent && !self.at_end() {
            self.check_char()?;
            if indent == 0 && self.at_document_marker() {
                break;
            }
            let is_blank = is_blank(self.byte(0));
            if !is_literal && after_line && !after_blank && !is_blank {
                fold(&mut out, breaks + 1);
            } else {
                let lines = breaks + usize::from(after_line);
                out.extend(std::iter::repeat_n('\n', lines));
            }
            after_line = false;
            breaks = 0;
            after_blank = is_blank;
            let line = self.offset;
            while !self.at_line_end() {
                self.skip();
            }
            out.push_str(&self.text[line..self.offset]);
            if !is_break(self.byte(0)) {
                break;
            }
            self.skip_break();
            after_line = true;
            breaks += self.skip_empty_lines(indent);
        }
        self.check_char()?;
        if ending != Some(b'-')
            && (after_line || self.at_end() && self.mark.column >= indent.max(1))
        {
            out.push('\n');
        }
        if ending == Some(b'+') {
            out.extend(std::iter::repeat_n('\n', breaks));
        }
        check_text(&out, start)?;
        self.insert_scalar(place, out.into(), false, start);
        Ok(())
    }

    /// Goes to the column `indent` over empty lines, and counts them.
    fn skip_empty_lines(&mut self, indent: usize) -> usize {
        let mut lines = 0;
        loop {
            while self.mark.column < indent && self.byte(0) == b' ' {
                self.skip();
            }
            if !is_break(self.byte(0)) {
                return lines;
            }
            self.skip_break();
            lines += 1;
        }
    }

    fn fetch_quoted(&mut self, quote: u8) -> Result<(), Fault> {
        self.save_key();
        self.allows_key = false;
        let place = self.tokens.len();
        let at = self.mark;
        self.skip_solid();
        let mut out = String::new();
        loop {
            if self.mark.column == 0 && self.at_document_marker() {
                let why = "while scanning a quoted scalar, found unexpected document indicator";
                return fail(at, why);
            }
            if self.at_end() {
                return fail(at, "unclosed quote");
            }
            self.check_char()?;
            // A backslash at the end of a line joins it with the next one.
            let mut is_joined = false;
            while !is_space_or_end(self.byte(0)) {
                match (quote, self.byte(0), self.byte(1)) {
                    (b'\'', b'\'', b'\'') => {
                        out.push('\'');
                        self.skip_solid();
                        self.skip_solid();
                    }
                    (_, byte, _) if byte == quote => break,
                    (b'"', b'\\', next) if is_break(next) => {
                        self.skip_solid();
                        self.skip_break();
                        is_joined = true;
                        break;
                    }
                    (b'"', b'\\', _) => out.push(self.escape(at)?),
                    _ => match self.char() {
                        Some(c) if is_printable(c) => {
                            out.push(c);
                            self.skip_solid();
                        }
                        _ => break,
                    },
                }
            }
            if self.byte(0) == quote && !is_joined {
                break;
            }
            // Blanks count unless a line break follows them.
            let kept = out.len();
            let mut breaks = 0;
            loop {
                match self.byte(0) {
                    b'\n' | b'\r' => {
                        if !is_joined && breaks == 0 {
                            out.truncate(kept);
                        }
                        breaks += 1;
                        self.skip_break();
                    }
                    blank @ (b' ' | b'\t') => {
                        if !is_joined && breaks == 0 {
                            out.push(blank.into());
                        }
                        self.skip();
                    }
                    _ => break,
                }
            }
            if is_joined {
                out.extend(std::iter::repeat_n('\n', breaks));
            } else {
                fold(&mut out, breaks);
            }
        }
        self.skip_solid();
        self.skip_line_rest()?;
        self.check_char()?;
        let can_follow = match self.byte(0) {
            b':' => !self.flows.is_empty() || at.line == self.mark.line,
            b',' | b'}' | b']' => !self.flows.is_empty(),
            _ => self.at_line_end(),
        };
        if !can_follow {
            let why = if quote == b'\'' {
                "invalid trailing content after single-quoted scalar"
            } else {
                "invalid trailing content after double-quoted scalar"
            };
            return fail(self.mark, why);
        }
        let saw_comment = self.skip_to_token()?;
        self.adjacent_value = (!saw_comment).then_some(self.mark.index);
        self.insert_scalar(place, out.into(), false, at);
        Ok(())
    }

    /// Reads a backslash and what it escapes.
    fn escape(&mut self, at: Mark) -> Result<char, Fault> {
        const NO_NUMBER: &str =
            "while parsing a quoted scalar, did not find expected hexadecimal number";
        const NO_CHARACTER: &str =
            "while parsing a quoted scalar, found invalid Unicode character escape code";
        let digits = match self.byte(1) {
            b'x' => 2,
            b'u' => 4,
            b'U' => 8,
            _ => 0,
        };
        let simple = match self.byte(1) {
            b'0' => '\0',
            b'a' => '\x07',
            b'b' => '\x08',
            b't' | b'\t' => '\t',
            b'n' => '\n',
            b'v' => '\x0b',
            b'f' => '\x0c',
            b'r' => '\r',
            b'e' => '\x1b',
            same @ (b' ' | b'"' | b'/' | b'\\') => same.into(),
            b'N' => '\u{85}',
            b'_' => '\u{a0}',
            b'L' => '\u{2028}',
            b'P' => '\u{2029}',
            _ if digits > 0 => '\0',
            _ => {
                let why = "while parsing a quoted scalar, found unknown escape character";
                return fail(at, why);
            }
        };
        self.skip_solid();
        self.skip_solid();
        if digits == 0 {
            return Ok(simple);
        }
        let Some(mut code) = self.hexadecimal(digits) else {
            return fail(at, NO_NUMBER);
        };
        if digits == 4 && (0xd800..0xdc00).contains(&code) {
            if self.byte(0) != b'\\' || self.byte(1) != b'u' {
                let why = "while parsing a quoted scalar, found high surrogate without following low surrogate";
                return fail(at, why);
            }
            self.skip_solid();
            self.skip_solid();
            let Some(low) = self.hexadecimal(4) else {
                return fail(at, format!("{NO_NUMBER} for low surrogate"));
            };
            if !(0xdc00..0xe000).contains(&low) {
                let why = "while parsing a quoted scalar, found invalid low surrogate";
                return fail(at, why);
            }
            code = 0x10000 + ((code - 0xd800) << 10) + (low - 0xdc00);
        } else if digits == 4 && (0xdc00..0xe000).contains(&code) {
            let why = "while parsing a quoted scalar, found unpaired low surrogate";
            return fail(at, why);
        }
        char::from_u32(code).map_or_else(|| fail(at, NO_CHARACTER), Ok)
    }

    fn hexadecimal(&mut self, digits: usize) -> Option<u32> {
        let mut code = 0;
        for ahead in 0..digits {
            code = code << 4 | char::from(self.byte(ahead)).to_digit(16)?;
        }
        for _ in 0..digits {
            self.skip_solid();
        }
        Some(code)
    }

    /// Reads a text without quotes. It can go on over several lines.
    fn fetch_plain(&mut self) -> Result<(), Fault> {
        self.save_key();
        self.allows_key = false;
        let place = self.tokens.len();
        self.undo_deepen();
        let indent = self.indent + 1;
        let at = self.mark;
        let mut out = Cow::Borrowed("");
        // The white space between two parts of the text.
        let mut blanks = "";
        let mut breaks = 0;
        loop {
            if self.mark.column == 0 && self.at_document_marker() {
                break;
            }
            if self.byte(0) == b'#' {
                if !out.is_empty() && !blanks.is_empty() && self.flows.is_empty() {
                    self.cut_by_comment = Some(self.mark);
                }
                break;
            }
            if out.is_empty()
                && !self.flows.is_empty()
                && self.byte(0) == b'-'
                && is_flow(self.byte(1))
            {
                let why = "plain scalar cannot start with '-' followed by ,[]{}";
                return fail(self.mark, why);
            }
            let is_part = |scan: &Self| !is_space_or_end(scan.byte(0)) && scan.can_be_plain();
            if is_part(self) {
                let is_new_line = self.at_line_start;
                let part = self.skip_solid_while(is_part);
                if out.is_empty() {
                    out = Cow::Borrowed(part);
                } else {
                    let out = out.to_mut();
                    if is_new_line {
                        fold(out, breaks);
                    } else {
                        out.push_str(blanks);
                    }
                    out.push_str(part);
                }
                blanks = "";
                breaks = 0;
            }
            if !is_blank(self.byte(0)) && !is_break(self.byte(0)) {
                break;
            }
            let start = self.offset;
            while is_blank(self.byte(0)) || is_break(self.byte(0)) {
                if is_break(self.byte(0)) {
                    self.skip_break();
                    blanks = "";
                    breaks += 1;
                } else if self.at_line_start && self.column() < indent && self.byte(0) == b'\t' {
                    self.skip_line_rest()?;
                    if !self.at_line_end() {
                        return fail(at, "while scanning a plain scalar, found a tab");
                    }
                } else {
                    self.skip();
                    if !self.at_line_start {
                        blanks = &self.text[start..self.offset];
                    }
                }
            }
            if self.flows.is_empty() && self.column() < indent {
                break;
            }
        }
        self.allows_key |= self.at_line_start;
        check_text(&out, at)?;
        self.check_char()?;
        if out.is_empty() {
            return fail(at, "unexpected end of plain scalar");
        }
        self.insert_scalar(place, out, true, at);
        Ok(())
    }
}
