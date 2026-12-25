//! Look-around and references to groups in a pattern, for a parser that does not know them.
//!
//! The parser of the crate `regex` reads the rest of the syntax very well. So it gets a text with
//! plain groups in the places of what it does not know, and a [`Mark`] tells what such a group
//! stands for: `(?=a)` becomes `(?:a)`, and `\1` becomes `(?:)`.

use regex_syntax::ast::Ast;

/// Something that only the backtracker matches, and where its group starts in the masked text.
pub(crate) struct Mark {
    at: usize,
    pub(crate) kind: MarkKind,
}

pub(crate) enum MarkKind {
    LookAround {
        is_behind: bool,
        is_negated: bool,
    },
    /// The text of the first of these groups that took part in the match.
    Back(Vec<u32>),
}

impl Mark {
    /// The mark in whose place the group `ast` stands.
    pub(crate) fn of<'m>(ast: &Ast, marks: &'m [Self]) -> Option<&'m MarkKind> {
        let at = ast.span().start.offset;
        let mark = marks.iter().find(|mark| mark.at == at);
        mark.map(|mark| &mark.kind)
    }

    pub(crate) fn is_in(&self, ast: &Ast) -> bool {
        (ast.span().start.offset..ast.span().end.offset).contains(&self.at)
    }
}

/// What a brace after it means: a count follows an atom, and only there.
#[derive(Clone, Copy, PartialEq)]
enum Previous {
    Nothing,
    Atom,
    Quantifier,
}

enum Found<'a> {
    /// The start of the group, such as `(?<!`.
    LookAround(&'static str),
    Number(u32),
    Name(&'a str),
}

struct Masker<'a> {
    rest: &'a str,
    /// The pattern is JavaScript. The others are for `fancy-regex`, which knows a few forms more.
    is_ecma: bool,
    out: String,
    found: Vec<(usize, Found<'a>)>,
    groups: u32,
    names: Vec<(&'a str, u32)>,
    /// How deep the place is in classes, which hold no groups.
    depth: usize,
    previous: Previous,
}

/// The masked `pattern` and its marks. Groups lose their names, because two can share one, and a
/// `{` that stands for itself gets a backslash, as in `a{x` and `a{1}{2}`.
///
/// `None` when a reference leads to no group, or when the pattern ends too early.
pub(crate) fn mask(pattern: &str, is_ecma: bool) -> Option<(String, Vec<Mark>)> {
    let mut masker = Masker {
        rest: pattern,
        is_ecma,
        out: String::with_capacity(pattern.len()),
        found: Vec::new(),
        groups: 0,
        names: Vec::new(),
        depth: 0,
        previous: Previous::Nothing,
    };
    while let Some(c) = masker.rest.chars().next() {
        masker.previous = masker.step(c)?;
    }
    let marks = masker.found.iter().map(|(at, found)| {
        Some(Mark {
            at: *at,
            kind: masker.resolve(found)?,
        })
    });
    let marks = marks.collect::<Option<_>>()?;
    Some((masker.out, marks))
}

impl<'a> Masker<'a> {
    fn skip(&mut self, length: usize) -> &'a str {
        let (skipped, rest) = self.rest.split_at(length);
        self.rest = rest;
        skipped
    }

    fn copy(&mut self, length: usize) {
        let copied = self.skip(length);
        self.out.push_str(copied);
    }

    fn replace(&mut self, length: usize, with: &str) {
        self.skip(length);
        self.out.push_str(with);
    }

    /// Takes one item, which starts with `c`.
    fn step(&mut self, c: char) -> Option<Previous> {
        match c {
            '\\' => self.escape()?,
            '[' => {
                self.depth += 1;
                self.copy(1);
                // A bracket that comes first stands for itself.
                self.copy(usize::from(self.rest.starts_with('^')));
                self.copy(usize::from(self.rest.starts_with(']')));
            }
            _ if self.depth > 0 => {
                self.depth -= usize::from(c == ']');
                self.copy(c.len_utf8());
            }
            '(' => return self.group(),
            '{' => {
                let count = count_length(self.rest);
                let Some(length) = count.filter(|_| self.previous == Previous::Atom) else {
                    self.replace(1, r"\{");
                    return Some(Previous::Atom);
                };
                if self.rest.starts_with("{,") {
                    // The least count can be left out.
                    self.replace(1, "{0");
                    self.copy(length - 1);
                } else {
                    self.copy(length);
                }
                return Some(Previous::Quantifier);
            }
            _ => {
                self.copy(c.len_utf8());
                return Some(match c {
                    '*' | '+' | '?' => Previous::Quantifier,
                    '|' => Previous::Nothing,
                    _ => Previous::Atom,
                });
            }
        }
        Some(Previous::Atom)
    }

    fn mark(&mut self, length: usize, found: Found<'a>, with: &str) {
        self.found.push((self.out.len(), found));
        self.replace(length, with);
    }

    fn escape(&mut self) -> Option<()> {
        let escaped = &self.rest[1..];
        let letter = escaped.chars().next()?;
        let length = 1 + letter.len_utf8();
        let after = &self.rest[length..];
        if self.depth == 0 {
            if matches!(letter, '1'..='9') {
                let digits = escaped.bytes().take_while(u8::is_ascii_digit).count();
                let number = escaped[..digits].parse().ok()?;
                self.mark(1 + digits, Found::Number(number), "(?:)");
                return Some(());
            }
            if let Some(name) = escaped.strip_prefix("k<") {
                let name = name.split_once('>')?.0;
                self.mark(r"\k<>".len() + name.len(), Found::Name(name), "(?:)");
                return Some(());
            }
        }
        match letter {
            'c' if self.is_ecma => {
                let control = after.chars().next().filter(char::is_ascii_alphabetic)?;
                self.replace(length + 1, control_character(control).encode_utf8(&mut [0]));
            }
            'e' if !self.is_ecma => self.replace(length, "\x1B"),
            // The end of the text, or a place with only line breaks after it.
            'Z' if !self.is_ecma && self.depth == 0 => {
                self.mark(length, Found::LookAround("(?="), r"(?:\n*\z)");
            }
            'b' if !self.is_ecma && self.depth > 0 => self.replace(length, "\x08"),
            // Outside of a class these are assertions and references.
            'A' | 'B' | 'G' | 'K' | 'R' | 'k' | 'z' if !self.is_ecma && self.depth > 0 => {
                self.skip(1);
                self.copy(1);
            }
            _ if !letter.is_ascii() => {
                self.skip(1);
                self.copy(letter.len_utf8());
            }
            // `\p{L}`, `\u{61}` and `\b{start}`, whose braces are no count.
            'p' | 'P' | 'x' | 'u' | 'U' | 'b' | 'B'
                if after.starts_with('{')
                    && (!matches!(letter, 'b' | 'B') || count_length(after).is_none()) =>
            {
                self.copy(length + after.find('}')? + 1);
            }
            _ => self.copy(length),
        }
        Some(())
    }

    fn group(&mut self) -> Option<Previous> {
        let rest = self.rest;
        let starts = ["(?=", "(?!", "(?<=", "(?<!"];
        let name = rest.strip_prefix("(?<").or(rest.strip_prefix("(?P<"));
        if let Some(start) = starts.into_iter().find(|start| rest.starts_with(start)) {
            self.mark(start.len(), Found::LookAround(start), "(?:");
        } else if let Some((name, body)) = name.and_then(|name| name.split_once('>')) {
            self.groups += 1;
            self.names.push((name, self.groups));
            self.replace(rest.len() - body.len(), "(");
        } else if rest.starts_with("(?") {
            let end = rest.find([':', ')'])?;
            self.copy(end + 1);
            if rest[end..].starts_with(')') {
                // Flags for what follows. No count can follow them.
                return Some(Previous::Atom);
            }
        } else {
            self.groups += 1;
            self.copy(1);
        }
        Some(Previous::Nothing)
    }

    fn resolve(&self, found: &Found) -> Option<MarkKind> {
        let numbers = match *found {
            Found::LookAround(start) => {
                return Some(MarkKind::LookAround {
                    is_behind: start.contains('<'),
                    is_negated: start.ends_with('!'),
                });
            }
            Found::Number(number) => vec![number],
            Found::Name(wanted) => {
                let named = self.names.iter().filter(|(name, _)| *name == wanted);
                named.map(|(_, number)| *number).collect()
            }
        };
        let is_known = numbers.first().is_some_and(|first| *first <= self.groups);
        is_known.then_some(MarkKind::Back(numbers))
    }
}

/// The length of a count such as `{2,9}` at the start of `text`, when it is one.
fn count_length(text: &str) -> Option<usize> {
    let count = text.strip_prefix('{')?.split_once('}')?.0;
    let (low, high) = count.split_once(',').unwrap_or((count, "0"));
    let is_number = |text: &str| text.bytes().all(|c| c.is_ascii_digit());
    let is_count = is_number(low) && is_number(high) && !count.is_empty();
    is_count.then_some(count.len() + 2)
}

/// The character that `\c` with this letter stands for.
pub(crate) fn control_character(letter: char) -> char {
    (letter as u8 % 32) as char
}
