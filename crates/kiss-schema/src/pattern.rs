//! The patterns of a schema: JavaScript patterns on the engine of the crate `regex`.
//!
//! The parser of that crate reads the pattern, and the parts that JavaScript means in another way
//! change in the tree: `\d`, `\w`, `\s` and `.`. Look-around and references to groups are beyond
//! the engine, so [`Backtracker`] matches a pattern that has them.
//!
//! `fancy-regex`, on which the crate `jsonschema` builds, also takes some patterns that are not
//! JavaScript, such as `(?i)a(?!b)`. Their classes keep the meaning that they have in Rust.

use crate::backtrack::Backtracker;
use crate::ecma;
use crate::mask::{Mark, MarkKind, control_character, mask};
use regex_automata::meta::{Config, Regex};
use regex_automata::nfa::thompson::WhichCaptures;
use regex_syntax::ast::{
    self, Ast, ClassBracketed, ClassPerl, ClassPerlKind, ClassSet, ClassSetItem, ErrorKind, Flag,
    LiteralKind, RepetitionKind, RepetitionRange, SpecialLiteralKind,
};
use regex_syntax::hir::translate::Translator;
use regex_syntax::hir::{Class, ClassUnicode, Hir, HirKind, Look};
use std::borrow::Cow;

pub(crate) enum Pattern {
    Regex(Regex),
    /// `^[a-z]{1,64}$`: counting is cheaper than to build an automaton with 64 copies.
    Run {
        class: ClassUnicode,
        min: u32,
        max: Option<u32>,
    },
    Backtracker(Backtracker),
}

/// The search tried more than the limit allows, so the answer is not known.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct TooHard;

impl Pattern {
    /// `None` when the crate `jsonschema` takes `pattern` for no pattern.
    pub(crate) fn new(pattern: &str) -> Option<Self> {
        let mut text = escape_class_marks(pattern);
        let is_ecma = ecma::is_pattern(&text);
        let parsed = parse(&mut text);
        let has_ecma_classes = parsed.is_ok() || is_ecma;
        let (mut ast, marks) = match parsed {
            Ok(ast) if is_ecma => (ast, Vec::new()),
            Err(error)
                if !is_ecma
                    && !matches!(
                        error,
                        ErrorKind::UnsupportedLookAround | ErrorKind::UnsupportedBackreference
                    ) =>
            {
                return None;
            }
            _ => {
                let (masked, marks) = mask(&text, is_ecma)?;
                (ast::parse::Parser::new().parse(&masked).ok()?, marks)
            }
        };
        if has_ecma_classes {
            adapt(&mut ast)?;
        }
        if is_ecma && marks.is_empty() {
            // Before anything is cut off, the whole pattern has to make sense.
            if let Some(run) = as_run(&translate(&ast)?) {
                return Some(run);
            }
            shorten(&mut ast, Edge::Start);
            shorten(&mut ast, Edge::End);
        }
        if !is_sound(&ast, &marks) {
            None
        } else if marks.is_empty() {
            build(&translate(&ast)?).map(Self::Regex)
        } else {
            Backtracker::new(&ast, &marks, is_ecma).map(Self::Backtracker)
        }
    }

    /// Whether `text` holds a match.
    pub(crate) fn is_match(&self, text: &str) -> Result<bool, TooHard> {
        match self {
            Self::Regex(regex) => Ok(regex.is_match(text)),
            Self::Run { class, min, max } => {
                let mut count = 0_usize;
                let is_run = text.chars().all(|c| {
                    count += 1;
                    max.is_none_or(|max| count <= max as usize) && contains(class, c)
                });
                Ok(is_run && count >= *min as usize)
            }
            Self::Backtracker(backtracker) => backtracker.is_match(text),
        }
    }
}

/// The automaton for `hir`, within the limits that the crate `regex` sets.
pub(crate) fn build(hir: &Hir) -> Option<Regex> {
    let config = Config::new()
        .nfa_size_limit(Some(10 << 20))
        .hybrid_cache_capacity(2 << 20)
        .which_captures(WhichCaptures::Implicit);
    Regex::builder().configure(config).build_from_hir(hir).ok()
}

pub(crate) fn contains(class: &ClassUnicode, c: char) -> bool {
    let at = class.ranges().partition_point(|range| range.end() < c);
    class
        .ranges()
        .get(at)
        .is_some_and(|range| range.start() <= c)
}

fn translate(ast: &Ast) -> Option<Hir> {
    Translator::new().translate("", ast).ok()
}

/// The [`Pattern::Run`] that `hir` is.
fn as_run(hir: &Hir) -> Option<Pattern> {
    let HirKind::Concat(parts) = hir.kind() else {
        return None;
    };
    let [start, run, end] = parts.as_slice() else {
        return None;
    };
    let is_whole = matches!(start.kind(), HirKind::Look(Look::Start))
        && matches!(end.kind(), HirKind::Look(Look::End));
    let HirKind::Repetition(run) = without_captures(run).kind() else {
        return None;
    };
    match without_captures(&run.sub).kind() {
        HirKind::Class(Class::Unicode(class)) if is_whole => Some(Pattern::Run {
            class: class.clone(),
            min: run.min,
            max: run.max,
        }),
        _ => None,
    }
}

fn without_captures(mut hir: &Hir) -> &Hir {
    while let HirKind::Capture(capture) = hir.kind() {
        hir = &capture.sub;
    }
    hir
}

#[derive(Clone, Copy)]
enum Edge {
    Start,
    End,
}

/// Cuts a count such as `{2,9}` at the edge of the pattern to the least one. Whether a text holds
/// a match stays the same, because a text that holds `a{2}` holds `a{2,9}`. The automaton gets
/// smaller, and some patterns fit into the size limit only so.
fn shorten(ast: &mut Ast, edge: Edge) {
    match ast {
        Ast::Repetition(repetition) => {
            let RepetitionKind::Range(RepetitionRange::Bounded(min, max)) = repetition.op.kind
            else {
                return;
            };
            if min == max {
                return;
            }
            let nothing = Ast::empty(repetition.span);
            match min {
                0 => *ast = nothing,
                1 => *ast = std::mem::replace(&mut repetition.ast, nothing),
                _ => repetition.op.kind = RepetitionKind::Range(RepetitionRange::Exactly(min)),
            }
        }
        Ast::Group(group) => shorten(&mut group.ast, edge),
        Ast::Alternation(alternation) => {
            alternation
                .asts
                .iter_mut()
                .for_each(|branch| shorten(branch, edge));
        }
        Ast::Concat(concat) => {
            let part = match edge {
                Edge::Start => concat.asts.first_mut(),
                Edge::End => concat.asts.last_mut(),
            };
            if let Some(part) = part {
                shorten(part, edge);
            }
        }
        _ => {}
    }
}

/// Parses `text`. The parser does not know `\cA`, so its control character takes its place.
fn parse(text: &mut Cow<'_, str>) -> Result<Ast, ErrorKind> {
    loop {
        let error = match ast::parse::Parser::new().parse(text) {
            Ok(ast) => return Ok(ast),
            Err(error) => error,
        };
        let (start, end) = (error.span().start.offset, error.span().end.offset);
        let letter = text[end..].chars().next().filter(char::is_ascii_alphabetic);
        match letter {
            Some(letter)
                if *error.kind() == ErrorKind::EscapeUnrecognized && &text[start..end] == r"\c" =>
            {
                text.to_mut()
                    .replace_range(start..=end, control_character(letter).encode_utf8(&mut [0]));
            }
            _ => return Err(error.kind().clone()),
        }
    }
}

/// Escapes what Rust reads as class operations and JavaScript reads as text: `[`, `&&`, `~~` and
/// `--` inside a class.
fn escape_class_marks(pattern: &str) -> Cow<'_, str> {
    #[derive(Clone, Copy, PartialEq)]
    enum Place {
        ItemStart,
        AfterItem,
        RangeEnd,
    }
    let mut out = String::new();
    let mut copied = 0;
    let mut in_class = false;
    let mut is_first = false;
    let mut place = Place::ItemStart;
    // The last item was a set such as `\d`, which starts no range.
    let mut after_set = false;
    let mut before = '\0';
    let mut chars = pattern.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        let next = chars.peek().map(|(_, next)| *next);
        let previous = std::mem::replace(&mut before, c);
        if c == '\\' {
            let escaped = chars.next();
            before = '\0';
            if !in_class {
                continue;
            }
            after_set = matches!(escaped, Some((_, 'd' | 'D' | 's' | 'S' | 'w' | 'W')));
        } else if !in_class {
            if c == '[' {
                (in_class, is_first) = (true, true);
                (place, after_set) = (Place::ItemStart, false);
            }
            continue;
        } else if c == ']' {
            in_class = false;
            continue;
        } else if c == '^' && is_first {
            is_first = false;
            continue;
        } else if c == '-'
            && !after_set
            && place == Place::AfterItem
            && next.is_some_and(|c| c != ']')
        {
            // The dash of a range. Escaping one dash of two is enough to avoid the operation.
            place = Place::RangeEnd;
            continue;
        } else {
            let is_double = next == Some(c) && (matches!(c, '&' | '~') || c == '-' && after_set);
            if is_double || c == '[' || c == '-' && (previous == '-' || next == Some('-')) {
                out.push_str(&pattern[copied..at]);
                out.push('\\');
                copied = at;
            }
            if is_double {
                chars.next();
                out.push(c);
                out.push('\\');
                copied = at + 1;
            }
            after_set = false;
        }
        is_first = false;
        place = if place == Place::RangeEnd {
            Place::ItemStart
        } else {
            Place::AfterItem
        };
    }
    if copied == 0 {
        return Cow::Borrowed(pattern);
    }
    out.push_str(&pattern[copied..]);
    Cow::Owned(out)
}

/// The white space of JavaScript.
const SPACE: &[(char, char)] = &[
    ('\t', '\r'),
    (' ', ' '),
    ('\u{A0}', '\u{A0}'),
    ('\u{1680}', '\u{1680}'),
    ('\u{2000}', '\u{200A}'),
    ('\u{2028}', '\u{2029}'),
    ('\u{202F}', '\u{202F}'),
    ('\u{205F}', '\u{205F}'),
    ('\u{3000}', '\u{3000}'),
    ('\u{FEFF}', '\u{FEFF}'),
];
const DIGIT: &[(char, char)] = &[('0', '9')];
const WORD: &[(char, char)] = &[('0', '9'), ('A', 'Z'), ('_', '_'), ('a', 'z')];
const LINE_END: &[(char, char)] = &[('\n', '\n'), ('\r', '\r'), ('\u{2028}', '\u{2029}')];

fn class(ranges: &[(char, char)], negated: bool, span: ast::Span) -> Box<ClassBracketed> {
    let literal = |c| ast::Literal {
        span,
        kind: LiteralKind::Verbatim,
        c,
    };
    let items = ranges.iter().map(|&(from, to)| {
        ClassSetItem::Range(ast::ClassSetRange {
            span,
            start: literal(from),
            end: literal(to),
        })
    });
    Box::new(ClassBracketed {
        span,
        negated,
        kind: ClassSet::union(ast::ClassSetUnion {
            span,
            items: items.collect(),
        }),
    })
}

fn ecma_class(perl: &ClassPerl) -> Box<ClassBracketed> {
    let ranges = match perl.kind {
        ClassPerlKind::Digit => DIGIT,
        ClassPerlKind::Space => SPACE,
        ClassPerlKind::Word => WORD,
    };
    class(ranges, perl.negated, perl.span)
}

/// Gives the classes in `ast` their meaning in JavaScript, which does not know `\a`.
fn adapt(ast: &mut Ast) -> Option<()> {
    match ast {
        Ast::Dot(span) => *ast = Ast::ClassBracketed(class(LINE_END, true, **span)),
        Ast::ClassPerl(perl) => *ast = Ast::ClassBracketed(ecma_class(perl)),
        Ast::ClassBracketed(class) => adapt_set(&mut class.kind),
        Ast::Literal(literal) => {
            let bell = LiteralKind::Special(SpecialLiteralKind::Bell);
            return (literal.kind != bell).then_some(());
        }
        Ast::Repetition(repetition) => adapt(&mut repetition.ast)?,
        Ast::Group(group) => adapt(&mut group.ast)?,
        Ast::Alternation(alternation) => alternation.asts.iter_mut().try_for_each(adapt)?,
        Ast::Concat(concat) => concat.asts.iter_mut().try_for_each(adapt)?,
        _ => {}
    }
    Some(())
}

fn adapt_set(set: &mut ClassSet) {
    match set {
        ClassSet::Item(item) => adapt_item(item),
        ClassSet::BinaryOp(operation) => {
            adapt_set(&mut operation.lhs);
            adapt_set(&mut operation.rhs);
        }
    }
}

fn adapt_item(item: &mut ClassSetItem) {
    match item {
        ClassSetItem::Perl(perl) => *item = ClassSetItem::Bracketed(ecma_class(perl)),
        ClassSetItem::Bracketed(class) => adapt_set(&mut class.kind),
        ClassSetItem::Union(union) => union.items.iter_mut().for_each(adapt_item),
        _ => {}
    }
}

/// Refuses what the parser takes and `fancy-regex` does not: `a**`, `(?:)*` and `(?-u)`.
fn is_sound(ast: &Ast, marks: &[Mark]) -> bool {
    let has_unicode = |flags: &ast::Flags| flags.flag_state(Flag::Unicode) != Some(false);
    match ast {
        Ast::Flags(set) => has_unicode(&set.flags),
        Ast::Repetition(repetition) => {
            // `a*+` is a repetition that gives nothing back in `fancy-regex`.
            let is_double = matches!(*repetition.ast, Ast::Repetition(_))
                && !(repetition.greedy && repetition.op.kind == RepetitionKind::OneOrMore);
            !is_double && !is_nothing(&repetition.ast, marks) && is_sound(&repetition.ast, marks)
        }
        Ast::Group(group) => {
            let flags = group.flags();
            flags.is_none_or(has_unicode) && is_sound(&group.ast, marks)
        }
        Ast::Alternation(alternation) => alternation.asts.iter().all(|b| is_sound(b, marks)),
        Ast::Concat(concat) => concat.asts.iter().all(|part| is_sound(part, marks)),
        _ => true,
    }
}

/// Whether nothing is there to repeat: no text at all, or only look-around.
fn is_nothing(ast: &Ast, marks: &[Mark]) -> bool {
    match ast {
        Ast::Empty(_) | Ast::Flags(_) => true,
        Ast::Group(group) => match Mark::of(ast, marks) {
            Some(mark) => matches!(mark, MarkKind::LookAround { .. }),
            None => group.capture_index().is_none() && is_nothing(&group.ast, marks),
        },
        Ast::Concat(concat) => {
            let is_text = |part: &&Ast| !matches!(part, Ast::Empty(_) | Ast::Flags(_));
            let mut parts = concat.asts.iter().filter(is_text);
            let first = parts.next();
            parts.next().is_none() && first.is_none_or(|part| is_nothing(part, marks))
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(pattern: &str, text: &str) -> &'static str {
        match Pattern::new(pattern).map(|pattern| pattern.is_match(text)) {
            None => "refused",
            Some(Err(TooHard)) => "too hard",
            Some(Ok(true)) => "yes",
            Some(Ok(false)) => "no",
        }
    }

    #[test]
    fn classes_are_those_of_javascript() {
        for (pattern, text, expected) in [
            (r"^\d+$", "123", "yes"),
            (r"^\d+$", "\u{663}", "no"),
            (r"^\s$", "\u{FEFF}", "yes"),
            (r"^\w$", "é", "no"),
            (r"^[^\w]$", "é", "yes"),
            ("^.$", "\u{2028}", "no"),
            ("^[[a]$", "[", "yes"),
            (r"^[\w--z]+$", "a-z", "yes"),
            (r"^[a&&b]+$", "a&b", "yes"),
            (r"^\cA$", "\u{1}", "yes"),
            (r"^\p{Lu}\u{41}$", "ÉA", "yes"),
            ("(?i:k)", "\u{212A}", "yes"),
        ] {
            assert_eq!(answer(pattern, text), expected, "{pattern} on {text:?}");
        }
        for pattern in [
            "(",
            "a**",
            r"\a",
            "[b-a]",
            r"[\d-x]",
            "(?-u)a",
            "(?:)*",
            r"\1(",
            "(?<x>a)(?<x>b)",
            r"\p{Foo}",
            r"(?i)\k<x>",
        ] {
            assert_eq!(answer(pattern, "a"), "refused", "{pattern}");
        }
    }

    #[test]
    fn look_around_and_references_backtrack() {
        for (pattern, text, expected) in [
            ("^(?!foo).*$", "food", "no"),
            ("^(?!foo).*$", "bar", "yes"),
            (r"^(?=.*\d)(?=.*[a-z]).{4,}$", "abc1", "yes"),
            (r"^(?=.*\d)(?=.*[a-z]).{4,}$", "abcd", "no"),
            ("(?<=a|bc)x", "bcx", "yes"),
            ("(?<!a)b", "ab", "no"),
            (r"^(\w)(\w)?\2\1$", "abba", "yes"),
            (r"^(\w)(\w)?\2\1$", "abab", "no"),
            (r"^(?:(?<n>a)|(?<n>b))\k<n>$", "bb", "yes"),
            (r"^(?i:(k))\1$", "kk", "yes"),
            (r"(?i)^(k)\1$", "k\u{212A}", "yes"),
            // An empty loop ends, and the engine takes the part that would try too much.
            ("^(?=(a*)*)b", "b", "yes"),
            (
                "^(?!b)(a+)+$",
                "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaab",
                "no",
            ),
            (
                r"^(?=(a+)+$)\1",
                "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaab",
                "too hard",
            ),
            // Not JavaScript, so the classes are those of Rust.
            (r"(?i)^(?!a)\d$", "\u{663}", "yes"),
            (r"^(?!b)a\Z", "a\n\n", "yes"),
            (r"^(?!b)a\Z", "a\nb", "no"),
            (r"^a\Z", "a", "refused"),
            (r"(?P<n>a)(?P=n)", "aa", "refused"),
            ("(?=a)a{x", "a{x", "yes"),
        ] {
            assert_eq!(answer(pattern, text), expected, "{pattern} on {text:?}");
        }
    }

    #[test]
    fn a_long_text_is_not_too_hard() {
        let text = "é b".repeat(20_000);
        for (pattern, expected) in [
            ("(?<!é )b", "no"),
            ("(?<!x|é)b", "yes"),
            ("^(?:(?!ab).)*$", "yes"),
            ("(?<=b)$", "yes"),
        ] {
            assert_eq!(answer(pattern, &text), expected, "{pattern}");
        }
    }

    #[test]
    fn a_large_count_needs_no_large_automaton() {
        let text = "a".repeat(5_000);
        for (pattern, expected) in [
            ("^.{1,262144}$", "yes"),
            (r"^\w{1,4999}$", "no"),
            (r"\w{99,262144}", "yes"),
            (r"x(?:\w{0,262144}|y)", "no"),
        ] {
            assert_eq!(answer(pattern, &text), expected, "{pattern}");
        }
    }
}
