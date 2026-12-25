//! Reads patterns in Oniguruma's dialect, which the syntax definitions are written in.
//!
//! The dialect differs from the `regex` crate's in look-arounds, back-references and calls of
//! groups, and in details: `\h` is a hexadecimal digit, `^` never matches after the last newline,
//! classes nest and intersect, and `(?i)ss` matches `ß`.

use crate::charset::{
    ByteSet, CharSet, DIGIT, END, HEX_DIGIT, SPACE, Sets, WORD, byte_at, char_at, is_ascii_word,
    width,
};
use crate::span::Span;

/// The error says why the pattern cannot be read.
pub type Result<T> = std::result::Result<T, &'static str>;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Greed {
    Greedy,
    Lazy,
    Possessive,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Ahead,
    NotAhead,
    Behind,
    NotBehind,
}

#[derive(Clone, Copy)]
pub enum Place {
    LineStart,
    LineEnd,
    TextStart,
    TextEnd,
    LastLineEnd,
    SearchStart,
    WordEdge,
    NotWordEdge,
}

/// One node of a parsed pattern. Children are numbers of other nodes, or runs of [`Pattern::kids`].
#[derive(Clone, Copy)]
pub enum Node {
    Empty,
    /// Bytes of [`Pattern::bytes`].
    Text(Span),
    One {
        set: u32,
    },
    Sequence(Span),
    Choice(Span),
    Repeat {
        body: u32,
        min: u32,
        max: u32,
        greed: Greed,
    },
    Group {
        body: u32,
        number: u32,
    },
    Atomic {
        body: u32,
    },
    Look {
        body: u32,
        side: Side,
    },
    At(Place),
    /// The text of an earlier group, in any case if `folded`.
    Again {
        number: u32,
        folded: bool,
    },
    /// `\g<1>`: the pattern of a group.
    Call {
        number: u32,
    },
}

/// The upper bound of a repetition without one.
pub const FOREVER: u32 = u32::MAX;

/// Conditions on the place where a match starts, used to skip a pattern without running it.
const NEEDS_WORD_EDGE: u8 = 1;
const NEEDS_LINE_START: u8 = 2;

/// What is known about the matches of a pattern without compiling it.
#[derive(Clone, Copy)]
pub struct Outline {
    /// What the first character of a match can be.
    first: ByteSet,
    needs: u8,
    /// Uses `\G`, so a match depends on where the search starts.
    pub anchored_to_search: bool,
}

impl Outline {
    /// Reads `text` as far as needed. Text that cannot be read gives an outline that admits any
    /// match.
    pub fn new(text: &str, scratch: &mut Pattern, sets: &mut Sets) -> Outline {
        let mut parser = Parser::new(text, scratch, sets, true);
        let root = parser.choice();
        let facts = root.map(|root| parser.pattern.facts[root as usize]);
        Outline {
            first: facts.map_or(ByteSet::ANYTHING, |facts| facts.eat | facts.pass),
            needs: facts.map_or(0, |facts| facts.needs),
            anchored_to_search: text.contains("\\G"),
        }
    }

    /// Whether a match can start between characters with the first bytes `before` and `next`.
    /// [`END`] stands for the start or the end of the line, which ends with its only newline.
    #[inline]
    pub fn admits(&self, before: u8, next: u8) -> bool {
        self.first.has(next)
            && (self.needs & NEEDS_LINE_START == 0 || before == END)
            && (self.needs & NEEDS_WORD_EDGE == 0
                // Wide characters may be part of a word or not.
                || before > END
                || next > END
                || is_ascii_word(before) != is_ascii_word(next))
    }
}

/// What is known about a node. If it takes text, that text starts within `eat`; if it takes none,
/// the text that follows starts within `pass`.
#[derive(Clone, Copy)]
pub struct Facts {
    pub eat: ByteSet,
    pub pass: ByteSet,
    pub needs: u8,
    /// An ASCII character that is part of every match or stands right after it, or 0.
    pub must: u8,
    /// How often Oniguruma goes back when the first character rules the node out.
    pub fails: u32,
}

/// Adds counts of failures, which only have to be right while they are small.
pub fn add_fails(a: u32, b: u32) -> u32 {
    (a + b).min(10_000)
}

/// A parsed pattern.
#[derive(Default)]
pub struct Pattern {
    pub nodes: Vec<Node>,
    pub facts: Vec<Facts>,
    pub kids: Vec<u32>,
    pub bytes: Vec<u8>,
    /// The body of each group; 0 stands for the whole pattern.
    pub groups: Vec<u32>,
}

impl Pattern {
    /// Reads `text` in place of what was there before, and returns the root node.
    pub fn parse(&mut self, text: &str, sets: &mut Sets) -> Result<u32> {
        let mut parser = Parser::new(text, self, sets, false);
        let root = parser.choice()?;
        if parser.at < text.len() {
            return Err("a `)` has no `(`");
        }
        self.groups[0] = root;
        for node in &self.nodes {
            if let Node::Again { number, .. } | Node::Call { number } = *node
                && number as usize >= self.groups.len()
            {
                return Err("the pattern refers to a group that does not exist");
            }
        }
        Ok(root)
    }

    fn facts_of(&self, sets: &Sets, node: Node) -> Facts {
        let free = Facts {
            eat: ByteSet::NONE,
            pass: ByteSet::ANYTHING,
            needs: 0,
            must: 0,
            fails: 0,
        };
        let taken = |eat, must| Facts {
            eat,
            pass: ByteSet::NONE,
            must,
            fails: 1,
            ..free
        };
        match node {
            Node::Empty => free,
            Node::Text(text) => {
                let byte = self.bytes[text.from as usize];
                taken(ByteSet::of(byte), if byte < 0x80 { byte } else { 0 })
            }
            Node::One { set } => taken(sets[set].bytes, 0),
            Node::Sequence(kids) => {
                let mut out = free;
                for &kid in &self.kids[kids.range()] {
                    let next = self.facts[kid as usize];
                    // Everything so far took no text, so the next part stands at the same place.
                    if out.eat == ByteSet::NONE {
                        out.needs |= next.needs;
                    }
                    if next.must != 0 {
                        out.must = next.must;
                    }
                    if out.pass == ByteSet::ANYTHING {
                        out.fails = add_fails(out.fails, next.fails);
                    }
                    out.eat = out.eat | out.pass & next.eat;
                    out.pass = out.pass & next.pass;
                }
                out
            }
            Node::Choice(kids) => self.kids[kids.range()]
                .iter()
                .map(|&kid| self.facts[kid as usize])
                .reduce(|a, b| Facts {
                    eat: a.eat | b.eat,
                    pass: a.pass | b.pass,
                    needs: a.needs & b.needs,
                    must: if a.must == b.must { a.must } else { 0 },
                    fails: add_fails(a.fails, b.fails),
                })
                .unwrap_or(free),
            Node::Repeat { body, min, .. } => {
                let inner = self.facts[body as usize];
                match min {
                    0 if inner.eat.is_one_ascii() => Facts {
                        eat: inner.eat,
                        ..free
                    },
                    0 => Facts {
                        eat: inner.eat,
                        fails: inner.fails,
                        ..free
                    },
                    _ => inner,
                }
            }
            Node::Group { body, .. } | Node::Atomic { body } => self.facts[body as usize],
            Node::Look {
                body,
                side: Side::Ahead,
            } => {
                let inner = self.facts[body as usize];
                Facts {
                    eat: ByteSet::NONE,
                    pass: inner.eat | inner.pass,
                    ..inner
                }
            }
            Node::Look { .. } => free,
            Node::At(Place::LineEnd | Place::LastLineEnd) => Facts {
                pass: ByteSet::of(END) | ByteSet::of(b'\n'),
                fails: 1,
                ..free
            },
            Node::At(Place::TextEnd) => Facts {
                pass: ByteSet::of(END),
                fails: 1,
                ..free
            },
            Node::At(Place::LineStart | Place::TextStart) => Facts {
                needs: NEEDS_LINE_START,
                ..free
            },
            Node::At(Place::WordEdge) => Facts {
                needs: NEEDS_WORD_EDGE,
                ..free
            },
            Node::At(_) => free,
            Node::Again { .. } | Node::Call { .. } => Facts {
                eat: ByteSet::ANYTHING,
                ..free
            },
        }
    }

    pub fn node(&mut self, sets: &Sets, node: Node) -> u32 {
        self.facts.push(self.facts_of(sets, node));
        self.nodes.push(node);
        self.nodes.len() as u32 - 1
    }

    fn sequence(&mut self, sets: &Sets, parts: &[u32]) -> u32 {
        match *parts {
            [] => self.node(sets, Node::Empty),
            [part] => part,
            _ => {
                let kids = Span::append(&mut self.kids, parts);
                self.node(sets, Node::Sequence(kids))
            }
        }
    }

    fn text(&mut self, sets: &Sets, text: &[u8]) -> u32 {
        let text = Span::append(&mut self.bytes, text);
        self.node(sets, Node::Text(text))
    }

    /// Builds a choice of `branches`. Branches that start alike share that start, and branches of
    /// one character become one set, so that a list of a thousand words costs one step per letter.
    fn one_of(&mut self, sets: &mut Sets, branches: &[u32]) -> u32 {
        let singles = branches.iter().try_fold(CharSet::NONE, |all, &branch| {
            let set = self.single(sets, branch)?;
            Some(sets.union(all, set))
        });
        if let Some(set) = singles {
            let set = sets.id(set);
            return self.node(sets, Node::One { set });
        }
        let mut out = Vec::new();
        let mut rest = branches;
        while let [first, others @ ..] = rest {
            // Branches with different first characters exclude each other, so their order is free.
            let mut heads: Vec<(Head, Vec<u32>)> = Vec::new();
            let mut taken = 0;
            for &branch in rest {
                let Some(head) = self.head(sets, branch) else {
                    break;
                };
                let bytes = head.bytes(sets);
                let mut others = heads.iter().filter(|(known, _)| *known != head);
                if others.any(|(other, _)| other.bytes(sets).overlaps(bytes)) {
                    break;
                }
                match heads.iter_mut().find(|(known, _)| *known == head) {
                    Some((_, tails)) => tails.push(branch),
                    None => heads.push((head, vec![branch])),
                }
                taken += 1;
            }
            if taken == 0 {
                out.push(*first);
                rest = others;
                continue;
            }
            for (head, tails) in heads {
                if let [branch] = tails[..] {
                    out.push(branch);
                    continue;
                }
                let rests: Vec<u32> = tails.iter().map(|&b| self.without_head(sets, b)).collect();
                let rest = self.one_of(sets, &rests);
                let head = match head {
                    Head::Letter(byte) => self.text(sets, &[byte]),
                    Head::Any(set) => self.node(sets, Node::One { set }),
                };
                out.push(self.sequence(sets, &[head, rest]));
            }
            rest = &rest[taken..];
        }
        self.choice(sets, &out)
    }

    fn choice(&mut self, sets: &Sets, branches: &[u32]) -> u32 {
        if let [branch] = *branches {
            return branch;
        }
        let kids = Span::append(&mut self.kids, branches);
        self.node(sets, Node::Choice(kids))
    }

    /// The set of a node that always takes exactly one character.
    pub fn single(&self, sets: &mut Sets, node: u32) -> Option<CharSet> {
        match self.nodes[node as usize] {
            Node::One { set } => Some(sets[set]),
            Node::Text(text) => {
                let bytes = &self.bytes[text.range()];
                if bytes.len() != width(bytes[0]) {
                    return None;
                }
                let c = char_at(std::str::from_utf8(bytes).ok()?, 0);
                Some(sets.range(c, c))
            }
            _ => None,
        }
    }

    /// The first thing that a node takes, if a choice can share it with other branches.
    fn head(&self, sets: &Sets, node: u32) -> Option<Head> {
        match self.nodes[node as usize] {
            Node::Text(text) => {
                let byte = self.bytes[text.from as usize];
                (byte < 0x80).then_some(Head::Letter(byte))
            }
            Node::One { set } => sets[set].is_ascii().then_some(Head::Any(set)),
            Node::Sequence(kids) => self.head(sets, self.kids[kids.from as usize]),
            _ => None,
        }
    }

    fn without_head(&mut self, sets: &Sets, node: u32) -> u32 {
        match self.nodes[node as usize] {
            Node::Text(Span { from, len }) if len > 1 => self.node(
                sets,
                Node::Text(Span {
                    from: from + 1,
                    len: len - 1,
                }),
            ),
            Node::Sequence(kids) => {
                let mut parts = self.kids[kids.range()].to_vec();
                parts[0] = self.without_head(sets, parts[0]);
                let skip = usize::from(matches!(self.nodes[parts[0] as usize], Node::Empty));
                self.sequence(sets, &parts[skip..])
            }
            _ => self.node(sets, Node::Empty),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Head {
    Letter(u8),
    Any(u32),
}

impl Head {
    fn bytes(self, sets: &Sets) -> ByteSet {
        match self {
            Head::Letter(byte) => ByteSet::of(byte),
            Head::Any(set) => sets[set].bytes,
        }
    }
}

/// What `(?imx)` sets. Options that change inside a group end with it.
#[derive(Clone, Copy, Default)]
struct Options {
    folded: bool,
    dot_all: bool,
    extended: bool,
}

struct Quantifier {
    min: u32,
    max: u32,
    greed: Greed,
    /// Its length in bytes.
    len: usize,
}

/// Text that one wide letter also stands for when case is ignored.
const LIGATURES: [(&[u8], u32, u32); 7] = [
    (b"ffi", 0xfb03, 0xfb03),
    (b"ffl", 0xfb04, 0xfb04),
    (b"ss", 0xdf, 0x1e9e),
    (b"ff", 0xfb00, 0xfb00),
    (b"fi", 0xfb01, 0xfb01),
    (b"fl", 0xfb02, 0xfb02),
    (b"st", 0xfb05, 0xfb06),
];

struct Parser<'a> {
    text: &'a str,
    at: usize,
    options: Options,
    /// Inside a look-behind, where Oniguruma ignores ligatures.
    behind: bool,
    /// The name of each group, or nothing.
    names: Vec<&'a str>,
    sets: &'a mut Sets,
    pattern: &'a mut Pattern,
    /// Skip what cannot change an [`Outline`].
    outline: bool,
}

impl<'a> Parser<'a> {
    fn new(text: &'a str, pattern: &'a mut Pattern, sets: &'a mut Sets, outline: bool) -> Self {
        pattern.nodes.clear();
        pattern.facts.clear();
        pattern.kids.clear();
        pattern.bytes.clear();
        pattern.groups.clear();
        pattern.groups.push(0);
        Parser {
            text,
            at: 0,
            options: Options::default(),
            behind: false,
            names: vec![""],
            sets,
            pattern,
            outline,
        }
    }

    fn rest(&self) -> &'a [u8] {
        self.text.as_bytes().get(self.at..).unwrap_or_default()
    }

    fn node(&mut self, node: Node) -> u32 {
        self.pattern.node(self.sets, node)
    }

    fn one(&mut self, set: CharSet) -> u32 {
        let set = self.sets.id(set);
        self.node(Node::One { set })
    }

    /// Reads alternatives up to a `)` or the end.
    fn choice(&mut self) -> Result<u32> {
        let mut branches = vec![self.branch()?];
        while self.rest().first() == Some(&b'|') {
            self.at += 1;
            branches.push(self.branch()?);
        }
        match branches[..] {
            [branch] => Ok(branch),
            _ => Ok(self.pattern.one_of(self.sets, &branches)),
        }
    }

    /// Skips white space and comments, which mean nothing under `(?x)`, and `(?#...)`.
    fn skip_ignored(&mut self) {
        loop {
            match self.rest() {
                [b' ' | b'\t' | b'\n' | b'\r' | 12, ..] if self.options.extended => self.at += 1,
                rest @ [b'#', ..] if self.options.extended => {
                    let end = rest.iter().position(|&b| b == b'\n');
                    self.at += end.unwrap_or(rest.len());
                }
                [b'(', b'?', b'#', ..] => {
                    self.at += 3;
                    while let [byte, ..] = self.rest() {
                        self.at += if *byte == b'\\' { 2 } else { 1 };
                        if *byte == b')' {
                            break;
                        }
                    }
                }
                _ => return,
            }
        }
    }

    /// Reads one alternative.
    fn branch(&mut self) -> Result<u32> {
        let mut parts = Vec::new();
        // For `LIGATURES`: the letter of each part that is one letter in either case, or 0.
        let mut letters = Vec::new();
        // The number of parts when plain text can still grow the last one.
        let mut run = 0;
        loop {
            self.skip_ignored();
            if matches!(self.rest(), [] | [b'|' | b')', ..]) {
                break;
            }
            if self.outline
                && let Some(&last) = parts.last()
                && self.pattern.facts[last as usize].pass == ByteSet::NONE
                // These may be the start of a ligature.
                && !matches!(letters.last(), Some(b'f' | b's'))
            {
                self.skip_branch()?;
                break;
            }
            // Most text is letters. The last one may have a quantifier.
            let is_letter = |b: &&u8| b.is_ascii_alphanumeric();
            let count = self.rest().iter().take_while(is_letter).count();
            if count > 2 && !self.options.folded {
                let text = &self.rest()[..count - 1];
                self.at += text.len();
                self.add_text(&mut parts, &mut run, text);
                letters.resize(parts.len(), 0);
                continue;
            }
            if let Some(c) = self.literal()? {
                let quantified = self.quantifier().is_some();
                if self.options.folded {
                    let plain = self.sets.range(c, c);
                    let set = self.sets.folded(plain);
                    if set != plain {
                        let one = self.one(set);
                        parts.push(self.quantified(one));
                        letters.push(if quantified || c > 0x7f {
                            0
                        } else {
                            c as u8 | 0x20
                        });
                        continue;
                    }
                }
                let c = char::from_u32(c).ok_or("a character code stands for no character")?;
                let mut buffer = [0; 4];
                let bytes = c.encode_utf8(&mut buffer).as_bytes();
                if quantified {
                    let piece = self.pattern.text(self.sets, bytes);
                    parts.push(self.quantified(piece));
                } else {
                    self.add_text(&mut parts, &mut run, bytes);
                }
                letters.resize(parts.len(), 0);
                continue;
            }

            letters.push(0);
            if self.reads_options() {
                // `(?i)` covers the rest of the enclosing group, alternatives included.
                let outer = self.options;
                self.read_options()?;
                self.at += 1;
                parts.push(self.choice()?);
                self.options = outer;
                break;
            }
            let atom = self.atom()?;
            parts.push(self.quantified(atom));
        }
        if self.options.folded && !self.behind {
            parts = self.with_ligatures(&parts, &letters);
        }
        Ok(self.pattern.sequence(self.sets, &parts))
    }

    /// Adds plain text to the last of `parts` if that is all text, or as a new part. `run` is the
    /// number of parts for which the first holds.
    fn add_text(&mut self, parts: &mut Vec<u32>, run: &mut usize, bytes: &[u8]) {
        if let Some(&last) = parts.last()
            && *run == parts.len()
            && let Node::Text(text) = &mut self.pattern.nodes[last as usize]
        {
            self.pattern.bytes.extend_from_slice(bytes);
            text.len += bytes.len() as u32;
        } else {
            parts.push(self.pattern.text(self.sets, bytes));
            *run = parts.len();
        }
    }

    /// Skips the rest of an alternative.
    fn skip_branch(&mut self) -> Result<()> {
        let mut depth = 0;
        // Options such as `(?i)` make later alternatives of the group a part of this one.
        let mut to_end = false;
        loop {
            self.skip_ignored();
            to_end |= depth == 0 && self.reads_options();
            match self.rest() {
                [] => return Ok(()),
                [b')', ..] if depth == 0 => return Ok(()),
                [b'|', ..] if depth == 0 && !to_end => return Ok(()),
                [b'[', ..] => {
                    self.at += 1;
                    self.class()?;
                    continue;
                }
                [b'\\', _, ..] => self.at += 1,
                [b'(', ..] => depth += 1,
                [b')', ..] => depth -= 1,
                _ => {}
            }
            self.next_char();
        }
    }

    /// Replaces letters such as `ss`, which also match one wide letter, by a choice of both.
    fn with_ligatures(&mut self, parts: &[u32], letters: &[u8]) -> Vec<u32> {
        let mut out = Vec::new();
        let mut from = 0;
        while from < parts.len() {
            // Ligatures can overlap, as in `ffss`.
            let mut end = from;
            let mut at = from;
            while at <= end && at < letters.len() {
                for (word, ..) in LIGATURES {
                    if letters[at..].starts_with(word) {
                        end = end.max(at + word.len());
                    }
                }
                at += 1;
            }
            if end == from {
                out.push(parts[from]);
                from += 1;
            } else {
                out.push(self.ligatures(&parts[from..end], &letters[from..end]));
                from = end;
            }
        }
        out
    }

    fn ligatures(&mut self, parts: &[u32], letters: &[u8]) -> u32 {
        let [first, others @ ..] = parts else {
            return self.node(Node::Empty);
        };
        let rest = self.ligatures(others, &letters[1..]);
        let mut branches = vec![self.pattern.sequence(self.sets, &[*first, rest])];
        for (word, a, b) in LIGATURES {
            if letters.starts_with(word) {
                let (a, b) = (self.sets.range(a, a), self.sets.range(b, b));
                let set = self.sets.union(a, b);
                let one = self.one(set);
                let after = self.ligatures(&parts[word.len()..], &letters[word.len()..]);
                branches.push(self.pattern.sequence(self.sets, &[one, after]));
            }
        }
        self.pattern.choice(self.sets, &branches)
    }

    /// The quantifier at the current place, after ignored text.
    fn quantifier(&mut self) -> Option<Quantifier> {
        self.skip_ignored();
        let (min, max, after) = match self.rest() {
            [b'*', after @ ..] => (0, FOREVER, after),
            [b'+', after @ ..] => (1, FOREVER, after),
            [b'?', after @ ..] => (0, 1, after),
            rest @ [b'{', ..] => return interval(rest),
            _ => return None,
        };
        let (greed, len) = match after {
            [b'?', ..] => (Greed::Lazy, 2),
            [b'+', ..] => (Greed::Possessive, 2),
            _ => (Greed::Greedy, 1),
        };
        Some(Quantifier {
            min,
            max,
            greed,
            len,
        })
    }

    /// Wraps `part` in the quantifiers that follow it.
    fn quantified(&mut self, part: u32) -> u32 {
        let mut out = part;
        while let Some(mut q) = self.quantifier() {
            self.at += q.len;
            let mut body = out;
            let simple = |min, max| min <= 1 && (max == 1 || max == FOREVER);
            if let Node::Repeat {
                body: inner,
                min,
                max,
                greed: Greed::Greedy,
            } = self.pattern.nodes[out as usize]
                && q.greed != Greed::Lazy
                && simple(min, max)
                && simple(q.min, q.max)
            {
                // `(?:x+)*` is `x*`. Without this step a failed match takes exponential time.
                body = inner;
                q.min *= min;
                q.max = q.max.max(max);
            }
            out = self.node(Node::Repeat {
                body,
                min: q.min,
                max: q.max,
                greed: q.greed,
            });
        }
        out
    }

    /// Whether `(?i)` or the like stands here: options with no body of their own.
    fn reads_options(&self) -> bool {
        self.rest().strip_prefix(b"(?").is_some_and(|rest| {
            let len = rest.iter().take_while(|b| b"imx-".contains(b)).count();
            len > 0 && rest.get(len) == Some(&b')')
        })
    }

    /// Reads `(?imx-imx` and stops at the `)` or `:` after it.
    fn read_options(&mut self) -> Result<()> {
        self.at += 2;
        let mut on = true;
        loop {
            match self.rest().first() {
                Some(b'-') => on = false,
                Some(b'i') => self.options.folded = on,
                Some(b'm') => self.options.dot_all = on,
                Some(b'x') => self.options.extended = on,
                Some(b')' | b':') => return Ok(()),
                Some(_) => return Err("only the options i, m and x are known"),
                None => return Err("a group has no `)`"),
            }
            self.at += 1;
        }
    }

    /// Reads `body)` and returns the body.
    fn body(&mut self) -> Result<u32> {
        let outer = self.options;
        let body = self.choice()?;
        if self.rest().is_empty() {
            return Err("a group has no `)`");
        }
        self.at += 1;
        self.options = outer;
        Ok(body)
    }

    /// Reads a group, a class, an escape or an anchor.
    fn atom(&mut self) -> Result<u32> {
        self.at += 1;
        let node = match self.text.as_bytes()[self.at - 1] {
            b'(' => return self.group(),
            b'[' => {
                let mut set = self.class()?;
                if self.options.folded {
                    set = self.sets.folded(set);
                }
                return Ok(self.one(set));
            }
            b'.' => {
                let mut set = CharSet::ALL;
                if !self.options.dot_all {
                    let newline = self.sets.range(10, 10);
                    set = self.sets.complement(newline);
                }
                return Ok(self.one(set));
            }
            b'^' => Node::At(Place::LineStart),
            b'$' => Node::At(Place::LineEnd),
            b'\\' => {
                // `literal` has seen that a character follows.
                let c = self.text.as_bytes()[self.at];
                self.at += 1;
                if let Some(set) = self.type_escape(c)? {
                    return Ok(self.one(set));
                }
                let folded = self.options.folded;
                match c {
                    b'b' => Node::At(Place::WordEdge),
                    b'B' => Node::At(Place::NotWordEdge),
                    b'A' => Node::At(Place::TextStart),
                    b'z' => Node::At(Place::TextEnd),
                    b'Z' => Node::At(Place::LastLineEnd),
                    b'G' => Node::At(Place::SearchStart),
                    b'g' => Node::Call {
                        number: self.reference()?,
                    },
                    b'k' => Node::Again {
                        number: self.reference()?,
                        folded,
                    },
                    b'1'..=b'9' => {
                        self.at -= 1;
                        let (number, len) = number(self.rest());
                        self.at += len;
                        Node::Again { number, folded }
                    }
                    _ => {
                        return Err("this escape is not known");
                    }
                }
            }
            _ => {
                return Err("a quantifier has nothing to repeat");
            }
        };
        Ok(self.node(node))
    }

    /// Reads up to `close` and past it, and returns the text before it.
    fn until(&mut self, close: u8) -> &'a str {
        let from = self.at.min(self.text.len());
        let rest = self.rest();
        let len = rest.iter().position(|&b| b == close);
        let end = from + len.unwrap_or(rest.len());
        self.at = end + 1;
        &self.text[from..end]
    }

    /// Reads `<2>`, `<-1>`, `<name>` or the same in single quotes, and returns the group's number.
    fn reference(&mut self) -> Result<u32> {
        let quote = self.rest().first() == Some(&b'\'');
        self.at += 1;
        let name = self.until(if quote { b'\'' } else { b'>' });
        if self.at > self.text.len() {
            return Err("a group reference is not closed");
        }
        if let Ok(number) = name.parse::<i32>() {
            // A negative number counts back from here.
            let from = if number < 0 { self.names.len() } else { 0 };
            if let Ok(number) = u32::try_from(from as i32 + number) {
                return Ok(number);
            }
        }
        let known = self.names.iter().position(|n| !n.is_empty() && *n == name);
        known
            .map(|number| number as u32)
            .ok_or("a reference names a group that does not exist")
    }

    /// Reads what follows the `(` of a group.
    fn group(&mut self) -> Result<u32> {
        let (len, side) = match self.rest() {
            [b'?', b'=', _, ..] => (2, Side::Ahead),
            [b'?', b'!', _, ..] => (2, Side::NotAhead),
            [b'?', b'<', b'=', ..] => (3, Side::Behind),
            [b'?', b'<', b'!', ..] => (3, Side::NotBehind),
            [b'?', b'>', _, ..] => {
                self.at += 2;
                let body = self.body()?;
                return Ok(self.node(Node::Atomic { body }));
            }
            [b'?', b'<', _, ..] => {
                self.at += 2;
                let name = self.until(b'>');
                return self.numbered(name);
            }
            [b'?', _, _, ..] => {
                let outer = self.options;
                self.at -= 1;
                self.read_options()?;
                if self.rest()[0] != b':' {
                    return Err("this kind of group is not known");
                }
                self.at += 1;
                let body = self.body()?;
                self.options = outer;
                return Ok(body);
            }
            _ => return self.numbered(""),
        };
        self.at += len;
        let outer = self.behind;
        self.behind |= matches!(side, Side::Behind | Side::NotBehind);
        let body = self.body()?;
        self.behind = outer;
        Ok(self.node(Node::Look { body, side }))
    }

    fn numbered(&mut self, name: &'a str) -> Result<u32> {
        let number = self.names.len();
        self.names.push(name);
        self.pattern.groups.push(0);
        let body = self.body()?;
        self.pattern.groups[number] = body;
        Ok(self.node(Node::Group {
            body,
            number: number as u32,
        }))
    }

    /// The set for `\w` and its like, if `c` is the letter of one. The place is after that letter.
    fn type_escape(&mut self, c: u8) -> Result<Option<CharSet>> {
        let mut negative = c.is_ascii_uppercase();
        let set = match c.to_ascii_lowercase() {
            b'w' => self.sets.property(WORD),
            b'd' => self.sets.property(DIGIT),
            b's' => self.sets.property(SPACE),
            b'h' => self.sets.property(HEX_DIGIT),
            b'p' => {
                self.at += 1;
                if self.rest().first() == Some(&b'^') {
                    negative = !negative;
                    self.at += 1;
                }
                let name = self.until(b'}');
                self.sets
                    .named(name)
                    .ok_or("this character property is not in the data")?
            }
            _ => return Ok(None),
        };
        Ok(Some(if negative {
            self.sets.complement(set)
        } else {
            set
        }))
    }

    /// Reads one plain or escaped character, or leaves the place alone if something else is there.
    fn literal(&mut self) -> Result<Option<u32>> {
        match self.rest() {
            [b'\\'] => return Err("the pattern ends with `\\`"),
            [
                b'\\',
                b'w'
                | b'W'
                | b'd'
                | b'D'
                | b's'
                | b'S'
                | b'h'
                | b'H'
                | b'b'
                | b'B'
                | b'A'
                | b'z'
                | b'Z'
                | b'G'
                | b'1'..=b'9',
                ..,
            ]
            | [b'\\', b'p' | b'P', b'{', ..]
            | [b'\\', b'g' | b'k', b'<' | b'\'', ..]
            | [b'(' | b'[' | b'.' | b'^' | b'$' | b'*' | b'+' | b'?', ..] => return Ok(None),
            rest @ [b'{', ..] if interval(rest).is_some() => return Ok(None),
            _ => {}
        }
        self.character().map(Some)
    }

    /// Reads one character, which may be written as an escape.
    fn character(&mut self) -> Result<u32> {
        let first = self.next_char();
        if first != u32::from(b'\\') || self.rest().is_empty() {
            return Ok(first);
        }
        let c = self.next_char();
        Ok(match c as u8 {
            _ if c > 0x7f => c,
            b't' => 9,
            b'n' => 10,
            b'v' => 11,
            b'f' => 12,
            b'r' => 13,
            b'a' => 7,
            b'e' => 27,
            b'b' => 8,
            b'x' if self.rest().first() == Some(&b'{') => {
                self.at += 1;
                let c = self.digits(16, 8);
                if self.rest().first() != Some(&b'}') {
                    return Err("`\\x{` has no `}`");
                }
                self.at += 1;
                c
            }
            b'x' => self.digits(16, 2),
            b'u' => self.digits(16, 4),
            b'o' if self.rest().first() == Some(&b'{') => {
                self.at += 1;
                let c = self.digits(8, 11);
                self.at += 1;
                c
            }
            b'0'..=b'7' => {
                self.at -= 1;
                self.digits(8, 3)
            }
            b'c' if let Some(control) = self.rest().first() => {
                self.at += 1;
                u32::from(control & 0x1f)
            }
            _ => c,
        })
    }

    fn next_char(&mut self) -> u32 {
        let c = char_at(self.text, self.at);
        self.at += width(byte_at(self.text, self.at));
        c
    }

    /// Reads at most `most` digits.
    fn digits(&mut self, base: u32, most: usize) -> u32 {
        let mut number = 0_u32;
        for &byte in self.rest().iter().take(most) {
            let Some(digit) = char::from(byte).to_digit(base) else {
                break;
            };
            number = number.wrapping_mul(base).wrapping_add(digit);
            self.at += 1;
        }
        number
    }

    /// Reads what follows the `[` of a class. Classes nest, and `&&` keeps what both sides have.
    fn class(&mut self) -> Result<CharSet> {
        let negative = self.rest().first() == Some(&b'^');
        self.at += usize::from(negative);
        let first = self.at;
        let mut left = CharSet::ALL;
        let mut set = CharSet::NONE;
        loop {
            let more = match self.rest() {
                [] => {
                    return Err("a class has no `]`");
                }
                [b']', ..] if self.at > first => break,
                [b'&', b'&', ..] => {
                    self.at += 2;
                    left = self.sets.intersection(left, set);
                    set = CharSet::NONE;
                    continue;
                }
                [b'[', ..] => {
                    self.at += 1;
                    match self.posix() {
                        Some(named) => named,
                        None => self.class()?,
                    }
                }
                [b'\\', kind, after @ ..] if names_type(*kind, after) => {
                    self.at += 2;
                    self.type_escape(*kind)?.unwrap_or(CharSet::NONE)
                }
                _ => self.class_range()?,
            };
            set = self.sets.union(set, more);
        }
        self.at += 1;
        set = self.sets.intersection(left, set);
        if negative {
            // Case folding applies to what is written, before `^` turns it around.
            if self.options.folded {
                set = self.sets.folded(set);
            }
            set = self.sets.complement(set);
        }
        Ok(set)
    }

    /// Reads a character of a class or a range of them.
    fn class_range(&mut self) -> Result<CharSet> {
        // `\x80` to `\xff` are bytes, and no character of UTF-8 text is one byte of that size.
        let is_byte = |rest: &[u8]| matches!(rest, [b'\\', b'x', next, ..] if *next != b'{');
        let mut byte = is_byte(self.rest());
        let from = self.character()?;
        let mut to = from;
        // `-` makes a range only between two characters.
        let range = match self.rest() {
            [b'-', b']' | b'[', ..] | [b'-', b'&', b'&', ..] => false,
            [b'-', b'\\', kind, ..] => !names_type(*kind, b"{"),
            [b'-', _, ..] => true,
            _ => false,
        };
        if range {
            self.at += 1;
            byte = is_byte(self.rest());
            to = self.character()?;
        }
        if byte {
            to = to.min(0x7f);
        }
        Ok(self.sets.range(from, to))
    }

    /// Reads `:alpha:]` after a `[`, or leaves the place alone.
    fn posix(&mut self) -> Option<CharSet> {
        let rest = self.text.get(self.at..)?.strip_prefix(':')?;
        let (name, _) = rest.split_once(":]")?;
        let (negative, word) = match name.strip_prefix('^') {
            Some(word) => (true, word),
            None => (false, name),
        };
        if !word.bytes().all(|b| b.is_ascii_lowercase()) {
            return None;
        }
        let set = self.sets.named(word)?;
        self.at += name.len() + 3;
        Some(if negative {
            self.sets.complement(set)
        } else {
            set
        })
    }
}

/// Whether `\` with `kind` and then `after` stands for a set of characters.
fn names_type(kind: u8, after: &[u8]) -> bool {
    match kind.to_ascii_lowercase() {
        b'w' | b'd' | b's' | b'h' => true,
        b'p' => after.first() == Some(&b'{'),
        _ => false,
    }
}

/// Reads `{2}`, `{2,}`, `{,3}` or `{2,3}`; anything else is plain text.
fn interval(text: &[u8]) -> Option<Quantifier> {
    let (min, min_len) = number(&text[1..]);
    let mut len = 1 + min_len;
    let mut max = min;
    let fixed = text.get(len) != Some(&b',');
    if !fixed {
        let (bound, max_len) = number(&text[len + 1..]);
        max = if max_len == 0 { FOREVER } else { bound };
        len += 1 + max_len;
        if min_len + max_len == 0 {
            return None;
        }
    } else if min_len == 0 {
        return None;
    }
    if text.get(len) != Some(&b'}') {
        return None;
    }
    len += 1;
    let quantifier = |min, max, greed, len| Quantifier {
        min,
        max,
        greed,
        len,
    };
    Some(if min > max {
        // Oniguruma reads `{3,1}` as a possessive `{1,3}`.
        quantifier(max, min, Greed::Possessive, len)
    } else if !fixed && text.get(len) == Some(&b'?') {
        // `{2}?` means zero times or twice, so its `?` is a quantifier of its own.
        quantifier(min, max, Greed::Lazy, len + 1)
    } else {
        quantifier(min, max, Greed::Greedy, len)
    })
}

/// The number at the start of `text`, and how many digits it has.
fn number(text: &[u8]) -> (u32, usize) {
    let digits = text.iter().take(6).take_while(|b| b.is_ascii_digit());
    digits.fold((0, 0), |(number, len), byte| {
        (number * 10 + u32::from(byte - b'0'), len + 1)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::Data;
    use crate::syntax::COUNT;

    #[test]
    fn an_outline_says_what_the_whole_pattern_says() {
        let (data, mut sets) = Data::load();
        for syntax in 0..COUNT as u32 {
            for text in data.patterns(syntax) {
                let mut pattern = Pattern::default();
                let Ok(root) = pattern.parse(&text, &mut sets) else {
                    continue;
                };
                let facts = pattern.facts[root as usize];
                let outline = Outline::new(&text, &mut pattern, &mut sets);

                assert_eq!(outline.first, facts.eat | facts.pass, "{text}");
                assert_eq!(outline.needs, facts.needs, "{text}");
            }
        }
    }
}
