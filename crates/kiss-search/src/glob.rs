//! Globs with the syntax, meaning and error texts of `globset` 0.4.
//!
//! That crate turns a glob into a regular expression for bytes. Here the same expression becomes a
//! set of positions, one for each byte that a match consumes, and a path is matched by moving a bit
//! set over them. Compiling costs little, and a match needs no state between calls.

use std::fmt;

/// Why a glob was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlobError(String);

impl fmt::Display for GlobError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for GlobError {}

#[derive(Debug, Clone, Copy, Default)]
pub struct GlobOptions {
    /// `*`, `?` and classes do not match `/`.
    pub literal_separator: bool,
    /// A `[` without its `]` is an ordinary character.
    pub allow_unclosed_class: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Token {
    Char(char),
    Any,
    Star,
    /// `**/` at the start.
    AnyDirsBefore,
    /// `/**` at the end.
    AnyDirsAfter,
    /// `/**/` in the middle.
    AnyDirsBetween,
    Class {
        negated: bool,
        ranges: Vec<(char, char)>,
    },
    Alternates(Vec<Vec<Token>>),
}

const MAX_DEPTH: usize = 100;

struct Parser<'a> {
    text: &'a str,
    options: GlobOptions,
    place: Place<'a>,
    /// Token lists that are still open. An alternate group starts a new one for each branch.
    branches: Vec<Vec<Token>>,
    /// Where the branches of each open group start.
    groups: Vec<usize>,
    found_unclosed: bool,
}

/// Where the parser is, to go back to.
#[derive(Clone)]
struct Place<'a> {
    rest: std::iter::Peekable<std::str::Chars<'a>>,
    before: Option<char>,
    current: Option<char>,
}

pub(crate) fn parse(text: &str, options: GlobOptions) -> Result<Vec<Token>, GlobError> {
    let mut parser = Parser {
        text,
        options,
        place: Place {
            rest: text.chars().peekable(),
            before: None,
            current: None,
        },
        branches: vec![Vec::new()],
        groups: Vec::new(),
        found_unclosed: false,
    };
    while let Some(c) = parser.bump() {
        match c {
            '?' => parser.push(Token::Any),
            '*' => parser.parse_star(),
            '[' if !parser.found_unclosed => parser.parse_class()?,
            '{' => {
                if parser.groups.len() >= MAX_DEPTH {
                    return Err(parser.error("alternate groups nested too deeply"));
                }
                parser.groups.push(parser.branches.len());
                parser.branches.push(Vec::new());
            }
            '}' => {
                let Some(start) = parser.groups.pop() else {
                    return Err(parser.error(
                        "unopened alternate group; missing '{' (maybe escape '}' with '[}]'?)",
                    ));
                };
                let group = parser.branches.split_off(start);
                parser.push(Token::Alternates(group));
            }
            ',' if !parser.groups.is_empty() => parser.branches.push(Vec::new()),
            '\\' => match parser.bump() {
                Some(next) => parser.push(Token::Char(next)),
                None => return Err(parser.error("dangling '\\'")),
            },
            _ => parser.push(Token::Char(c)),
        }
    }
    if parser.branches.len() > 1 {
        return Err(
            parser.error("unclosed alternate group; missing '}' (maybe escape '{' with '[{]'?)")
        );
    }
    Ok(parser.branches.swap_remove(0))
}

impl Parser<'_> {
    fn peek(&mut self) -> Option<char> {
        self.place.rest.peek().copied()
    }

    fn bump(&mut self) -> Option<char> {
        self.place.before = self.place.current;
        self.place.current = self.place.rest.next();
        self.place.current
    }

    fn open(&mut self) -> &mut Vec<Token> {
        self.branches
            .last_mut()
            .expect("the outermost list is open")
    }

    fn push(&mut self, token: Token) {
        self.open().push(token);
    }

    fn error(&self, why: &str) -> GlobError {
        GlobError(format!("error parsing glob '{}': {why}", self.text))
    }

    /// `**` means "any directories" only when it is a whole path component.
    fn parse_star(&mut self) {
        let before = self.place.before;
        if self.peek() != Some('*') {
            return self.push(Token::Star);
        }
        self.bump();
        let next = self.peek();
        let in_group = self.branches.len() > 1;
        let ends = next.is_none() || (in_group && matches!(next, Some(',' | '}')));
        if self.open().is_empty() {
            if matches!(next, None | Some('/')) {
                self.push(Token::AnyDirsBefore);
                self.bump();
                return;
            }
        } else if (before == Some('/') || (in_group && matches!(before, Some(',' | '{'))))
            && (ends || next == Some('/'))
        {
            if matches!(next, None | Some('/')) {
                self.bump();
            }
            let last = self.open().last_mut().expect("the list is not empty");
            if !matches!(last, Token::AnyDirsBefore | Token::AnyDirsAfter) {
                *last = if ends {
                    Token::AnyDirsAfter
                } else {
                    Token::AnyDirsBetween
                };
            }
            return;
        }
        self.push(Token::Star);
        self.push(Token::Star);
    }

    fn parse_class(&mut self) -> Result<(), GlobError> {
        let start = self.place.clone();
        let mut ranges: Vec<(char, char)> = Vec::new();
        let negated = matches!(self.peek(), Some('!' | '^'));
        if negated {
            self.bump();
        }
        let mut is_first = true;
        let mut in_range = false;
        loop {
            let Some(c) = self.bump() else {
                if !self.options.allow_unclosed_class {
                    return Err(self.error("unclosed character class; missing ']'"));
                }
                self.place = start;
                self.found_unclosed = true;
                self.push(Token::Char('['));
                return Ok(());
            };
            match c {
                ']' if !is_first => break,
                '-' if !is_first && !in_range => in_range = true,
                '[' if !in_range && self.peek() == Some(':') => match self.parse_posix_class() {
                    Some(more) => ranges.extend(more),
                    None => ranges.push((c, c)),
                },
                _ if in_range => {
                    let last = ranges.last_mut().expect("a range has a start");
                    if c < last.0 {
                        let from = last.0;
                        return Err(self.error(&format!("invalid range; '{from}' > '{c}'")));
                    }
                    last.1 = c;
                    in_range = false;
                }
                _ => ranges.push((c, c)),
            }
            is_first = false;
        }
        if in_range {
            ranges.push(('-', '-'));
        }
        self.push(Token::Class { negated, ranges });
        Ok(())
    }

    /// The rest of `[:name:]` after its `[`. A name that nobody knows leaves the parser behind it,
    /// as in the crate. Anything else that is no class goes back.
    fn parse_posix_class(&mut self) -> Option<&'static [(char, char)]> {
        let start = self.place.clone();
        self.bump();
        let mut name = String::new();
        loop {
            match self.bump() {
                Some(':') if self.peek() == Some(']') => {
                    self.bump();
                    return posix_ranges(&name);
                }
                Some(c @ 'a'..='z') if name.len() < 8 => name.push(c),
                _ => break,
            }
        }
        self.place = start;
        None
    }
}

fn posix_ranges(name: &str) -> Option<&'static [(char, char)]> {
    Some(match name {
        "alnum" => &[('0', '9'), ('A', 'Z'), ('a', 'z')],
        "alpha" => &[('A', 'Z'), ('a', 'z')],
        "blank" => &[('\t', '\t'), (' ', ' ')],
        "cntrl" => &[('\0', '\x1F'), ('\x7F', '\x7F')],
        "digit" => &[('0', '9')],
        "graph" => &[('!', '~')],
        "lower" => &[('a', 'z')],
        "print" => &[(' ', '~')],
        "punct" => &[('!', '/'), (':', '@'), ('[', '`'), ('{', '~')],
        "space" => &[('\t', '\r'), (' ', ' ')],
        "upper" => &[('A', 'Z')],
        "xdigit" => &[('0', '9'), ('A', 'F'), ('a', 'f')],
        _ => return None,
    })
}

/// A set of bytes.
#[derive(Clone, Copy, Default)]
struct ByteSet([u64; 4]);

impl ByteSet {
    fn add(&mut self, from: u8, to: u8) {
        for byte in from..=to {
            self.0[usize::from(byte >> 6)] |= 1 << (byte & 63);
        }
    }

    fn has(&self, byte: u8) -> bool {
        self.0[usize::from(byte >> 6)] >> (byte & 63) & 1 == 1
    }

    fn inverse(self) -> Self {
        Self(self.0.map(|word| !word))
    }
}

/// The positions where a part of the glob can start and end, and whether it can match nothing.
#[derive(Default)]
struct Part {
    first: Vec<u32>,
    last: Vec<u32>,
    is_optional: bool,
}

impl Part {
    fn nothing() -> Self {
        Self {
            is_optional: true,
            ..Self::default()
        }
    }

    fn or(mut self, other: Self) -> Self {
        self.first.extend(other.first);
        self.last.extend(other.last);
        self.is_optional |= other.is_optional;
        self
    }
}

struct Builder {
    bytes: Vec<ByteSet>,
    /// For each position, the positions that can come next.
    follow: Vec<Vec<u32>>,
    options: GlobOptions,
}

impl Builder {
    fn position(&mut self, bytes: ByteSet) -> Part {
        let at = self.bytes.len() as u32;
        self.bytes.push(bytes);
        self.follow.push(Vec::new());
        Part {
            first: vec![at],
            last: vec![at],
            is_optional: false,
        }
    }

    fn byte(&mut self, value: u8) -> Part {
        let mut bytes = ByteSet::default();
        bytes.add(value, value);
        self.position(bytes)
    }

    /// Any byte, without `/` when `in_name`.
    fn any(&mut self, in_name: bool) -> Part {
        let mut bytes = ByteSet::default();
        if in_name {
            bytes.add(b'/', b'/');
        }
        self.position(bytes.inverse())
    }

    /// Any run of bytes, without `/` when `in_name`.
    fn run(&mut self, in_name: bool) -> Part {
        let mut part = self.any(in_name);
        let at = part.first[0];
        self.follow[at as usize].push(at);
        part.is_optional = true;
        part
    }

    fn join(&mut self, mut left: Part, right: Part) -> Part {
        for last in &left.last {
            self.follow[*last as usize].extend(&right.first);
        }
        if left.is_optional {
            left.first.extend(&right.first);
        }
        if !right.is_optional {
            left.last.clear();
        }
        left.last.extend(right.last);
        left.is_optional &= right.is_optional;
        left
    }

    fn sequence(&mut self, tokens: &[Token]) -> Part {
        tokens.iter().fold(Part::nothing(), |all, token| {
            let next = self.token(token);
            self.join(all, next)
        })
    }

    fn token(&mut self, token: &Token) -> Part {
        let in_name = self.options.literal_separator;
        match token {
            Token::Char(c) => {
                let mut buffer = [0; 4];
                c.encode_utf8(&mut buffer)
                    .bytes()
                    .fold(Part::nothing(), |all, byte| {
                        let next = self.byte(byte);
                        self.join(all, next)
                    })
            }
            Token::Any => self.any(in_name),
            Token::Star => self.run(in_name),
            // `(?:/?|.*/)`
            Token::AnyDirsBefore => {
                let mut slash = self.byte(b'/');
                slash.is_optional = true;
                let deep = self.run(false);
                let end = self.byte(b'/');
                slash.or(self.join(deep, end))
            }
            // `/.*`
            Token::AnyDirsAfter => {
                let slash = self.byte(b'/');
                let rest = self.run(false);
                self.join(slash, rest)
            }
            // `(?:/|/.*/)`
            Token::AnyDirsBetween => {
                let slash = self.byte(b'/');
                let deep = self.byte(b'/');
                let rest = self.run(false);
                let deep = self.join(deep, rest);
                let end = self.byte(b'/');
                slash.or(self.join(deep, end))
            }
            Token::Class { negated, ranges } => self.position(class(*negated, ranges, in_name)),
            // An empty branch counts for nothing, as in the crate.
            Token::Alternates(branches) => branches
                .iter()
                .filter(|branch| !is_blank(branch))
                .map(|branch| self.sequence(branch))
                .reduce(Part::or)
                .unwrap_or_else(Part::nothing),
        }
    }
}

/// Whether a token list gives an empty expression.
fn is_blank(tokens: &[Token]) -> bool {
    tokens.iter().all(|token| {
        matches!(token, Token::Alternates(branches) if branches.iter().all(|branch| is_blank(branch)))
    })
}

/// The bytes of a class. The crate's expression is in byte mode, so each byte of a character above
/// 127 is a member of its own, and a range runs between the bytes beside the dash.
fn class(negated: bool, ranges: &[(char, char)], in_name: bool) -> ByteSet {
    let mut bytes = ByteSet::default();
    let mut add = |from: char, to: char| {
        let (mut low, mut high) = ([0; 4], [0; 4]);
        let low = from.encode_utf8(&mut low).as_bytes();
        let high = to.encode_utf8(&mut high).as_bytes();
        for byte in low.iter().chain(high) {
            bytes.add(*byte, *byte);
        }
        if from != to {
            bytes.add(low[low.len() - 1], high[0]);
        }
    };
    for &(from, to) in ranges {
        if in_name && !negated && (from..=to).contains(&'/') {
            if from < '/' {
                add(from, '.');
            }
            if to > '/' {
                add('0', to);
            }
        } else {
            add(from, to);
        }
    }
    if negated {
        if in_name {
            bytes.add(b'/', b'/');
        }
        return bytes.inverse();
    }
    bytes
}

/// A compiled glob. It matches whole paths with `/` between the components.
#[derive(Debug, Clone)]
pub struct Glob {
    /// The glob is `**`, which matches everything.
    is_everything: bool,
    matches_empty: bool,
    /// The text that every match ends in. Most paths fail on it at once.
    end: Vec<u8>,
    /// How many words a set of positions has.
    width: usize,
    first: Vec<u64>,
    last: Vec<u64>,
    /// For each byte, the positions that accept it.
    accept: Vec<u64>,
    /// For each position, the positions that can come next.
    follow: Vec<u64>,
}

fn set_bits(words: &mut [u64], positions: &[u32]) {
    for position in positions {
        words[*position as usize / 64] |= 1 << (position & 63);
    }
}

/// The characters after the last token of another kind.
fn literal_end(tokens: &[Token]) -> String {
    let is_char = |token: &Token| matches!(token, Token::Char(_));
    let from = tokens
        .iter()
        .rposition(|token| !is_char(token))
        .map_or(0, |at| at + 1);
    let chars = tokens[from..].iter().filter_map(|token| match token {
        Token::Char(c) => Some(*c),
        _ => None,
    });
    chars.collect()
}

/// The numbers of the bits that are set.
fn bits(mut word: u64) -> impl Iterator<Item = usize> {
    std::iter::from_fn(move || {
        let bit = (word != 0).then(|| word.trailing_zeros() as usize)?;
        word &= word - 1;
        Some(bit)
    })
}

impl Glob {
    pub fn new(text: &str, options: GlobOptions) -> Result<Self, GlobError> {
        Ok(Self::of(&parse(text, options)?, options))
    }

    pub(crate) fn of(tokens: &[Token], options: GlobOptions) -> Self {
        let mut builder = Builder {
            bytes: Vec::new(),
            follow: Vec::new(),
            options,
        };
        let all = builder.sequence(tokens);
        let count = builder.bytes.len();
        let width = count.div_ceil(64).max(1);
        let mut glob = Self {
            is_everything: tokens == [Token::AnyDirsBefore],
            matches_empty: all.is_optional,
            end: literal_end(tokens).into_bytes(),
            width,
            first: vec![0; width],
            last: vec![0; width],
            accept: vec![0; 256 * width],
            follow: vec![0; count * width],
        };
        set_bits(&mut glob.first, &all.first);
        set_bits(&mut glob.last, &all.last);
        for (at, bytes) in builder.bytes.iter().enumerate() {
            set_bits(&mut glob.follow[at * width..][..width], &builder.follow[at]);
            for byte in (0..=u8::MAX).filter(|byte| bytes.has(*byte)) {
                glob.accept[usize::from(byte) * width + at / 64] |= 1 << (at % 64);
            }
        }
        glob
    }

    /// Whether the glob matches the whole of `path`.
    pub fn is_match(&self, path: &[u8]) -> bool {
        let Some((start, rest)) = path.split_first() else {
            return self.matches_empty || self.is_everything;
        };
        if self.is_everything {
            return true;
        }
        if !path.ends_with(&self.end) {
            return false;
        }
        if self.width > 1 {
            return self.is_match_wide(path);
        }
        let mut now = self.first[0] & self.accept[usize::from(*start)];
        for byte in rest {
            if now == 0 {
                return false;
            }
            let next = bits(now).fold(0, |next, at| next | self.follow[at]);
            now = next & self.accept[usize::from(*byte)];
        }
        now & self.last[0] != 0
    }

    /// [`is_match`](Self::is_match) for a glob with more than 64 positions.
    fn is_match_wide(&self, path: &[u8]) -> bool {
        let mut next = self.first.clone();
        let mut now = vec![0; self.width];
        for byte in path {
            let accept = &self.accept[usize::from(*byte) * self.width..][..self.width];
            for ((now, next), accept) in now.iter_mut().zip(&mut next).zip(accept) {
                *now = std::mem::take(next) & accept;
            }
            if now.iter().all(|word| *word == 0) {
                return false;
            }
            for (at, word) in now.iter().enumerate() {
                for bit in bits(*word) {
                    let follow = &self.follow[(at * 64 + bit) * self.width..][..self.width];
                    for (next, follow) in next.iter_mut().zip(follow) {
                        *next |= follow;
                    }
                }
            }
        }
        now.iter()
            .zip(&self.last)
            .any(|(now, last)| now & last != 0)
    }
}

/// A glob that needs only one lookup. Ignore files hold mostly these.
#[derive(Debug, PartialEq)]
pub(crate) enum Simple {
    /// The last component is this text.
    Name(String),
    /// The last component ends in this text, which starts at its last dot.
    Extension(String),
    /// The path is this text.
    Path(String),
}

impl Simple {
    pub fn of(tokens: &[Token]) -> Option<Self> {
        let (any_dirs, rest) = match tokens {
            [Token::AnyDirsBefore, rest @ ..] => (true, rest),
            _ => (false, tokens),
        };
        let (is_extension, rest) = match rest {
            [Token::Star, Token::Char('.'), rest @ ..] if any_dirs => (true, rest),
            _ => (false, rest),
        };
        let mut text = String::from(if is_extension { "." } else { "" });
        for token in rest {
            match token {
                Token::Char('/') if any_dirs => return None,
                Token::Char('.') if is_extension => return None,
                Token::Char(c) => text.push(*c),
                _ => return None,
            }
        }
        match (text.is_empty(), is_extension, any_dirs) {
            (true, ..) => None,
            (_, true, _) => Some(Self::Extension(text)),
            (_, _, true) => Some(Self::Name(text)),
            _ => Some(Self::Path(text)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn matches(glob: &str, path: &str) -> bool {
        let options = GlobOptions {
            literal_separator: true,
            ..GlobOptions::default()
        };
        Glob::new(glob, options).unwrap().is_match(path.as_bytes())
    }

    #[test]
    fn stars_stay_inside_a_name_and_double_stars_do_not() {
        assert!(matches("src/*.rs", "src/main.rs"));
        assert!(!matches("src/*.rs", "src/a/main.rs"));
        assert!(matches("**/*.rs", "main.rs"));
        assert!(matches("**/*.rs", "a/b/main.rs"));
        assert!(matches("a/**/z", "a/z"));
        assert!(matches("a/**/z", "a/b/c/z"));
        assert!(matches("a/**", "a/b/c"));
        assert!(!matches("a/**", "a"));
        assert!(matches("**", ""));
    }

    #[test]
    fn classes_alternatives_and_escapes() {
        assert!(matches("[[:digit:]]x.{txt,md}", "1x.md"));
        assert!(!matches("[!a]b", "ab"));
        assert!(!matches("[!a]b", "/b"));
        assert!(matches("[+-0]", "+") && !matches("[+-0]", "/"));
        assert!(matches("{a{b,c},d}", "ac"));
        assert!(matches("\\{x\\}", "{x}"));
        assert!(matches("é?", "é\u{7f}") && !matches("é", "e"));
    }

    #[test]
    fn a_glob_with_more_than_64_positions_matches_the_same_way() {
        let name = "abcdefghij".repeat(9);
        let glob = format!("**/{name}*/{{x,{name}}}.rs");
        assert!(matches(&glob, &format!("q/{name}zz/x.rs")));
        assert!(matches(&glob, &format!("{name}/{name}.rs")));
        assert!(!matches(&glob, &format!("{name}/y.rs")));
    }

    #[test]
    fn errors_have_the_words_of_the_crate() {
        let error = |glob| {
            Glob::new(glob, GlobOptions::default())
                .unwrap_err()
                .to_string()
        };
        assert_eq!(
            error("**/{a"),
            "error parsing glob '**/{a': unclosed alternate group; missing '}' (maybe escape '{' with '[{]'?)"
        );
        assert_eq!(
            error("[z-a]"),
            "error parsing glob '[z-a]': invalid range; 'z' > 'a'"
        );
        assert_eq!(
            error("[a"),
            "error parsing glob '[a': unclosed character class; missing ']'"
        );
        assert_eq!(error("a\\"), "error parsing glob 'a\\': dangling '\\'");
    }

    #[test]
    fn usual_lines_need_one_lookup() {
        let simple = |glob| Simple::of(&parse(glob, GlobOptions::default()).unwrap());
        assert_eq!(simple("**/target"), Some(Simple::Name("target".into())));
        assert_eq!(simple("**/*.log"), Some(Simple::Extension(".log".into())));
        assert_eq!(simple("a/b"), Some(Simple::Path("a/b".into())));
        assert_eq!(simple("**/*.tar.gz"), None);
        assert_eq!(simple("**/a?"), None);
        assert_eq!(simple("**"), None);
    }
}
