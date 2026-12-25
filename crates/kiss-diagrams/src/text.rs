//! Reading and measuring text.

use crate::Result;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// The cells that `text` takes on a terminal line.
pub fn width(text: &str) -> usize {
    text.width()
}

/// The cells that a character takes alone. Control characters take none.
pub fn char_width(c: char) -> usize {
    c.width().unwrap_or(0)
}

/// The width of the widest line.
pub fn widest_line(text: &str) -> usize {
    text.lines().map(width).max().unwrap_or(0)
}

pub fn first_word(text: &str) -> &str {
    text.split_whitespace().next().unwrap_or_default()
}

/// The first line of a diagram and the others: trimmed, and without comments and blank lines.
/// `name` is for the error that there is none.
pub fn split_header<'a>(source: &'a str, name: &str) -> Result<(&'a str, Vec<&'a str>)> {
    let lines = source.lines().map(|line| without_comment(line).trim());
    let mut lines = lines.filter(|line| !line.is_empty());
    let Some(head) = lines.next() else {
        refuse!("missing {name} header line");
    };
    Ok((head, lines.collect()))
}

/// Whether a line only describes the diagram to screen readers.
pub fn is_description(line: &str) -> bool {
    line.starts_with("accTitle") || line.starts_with("accDescr")
}

/// The first word of a trimmed text, and the trimmed rest.
pub fn split_word(text: &str) -> (&str, &str) {
    let (word, rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
    (word, rest.trim())
}

/// `line` up to `%%` outside of quotes.
pub fn without_comment(line: &str) -> &str {
    let mut quoted = false;
    for (at, c) in line.char_indices() {
        quoted ^= c == '"';
        if !quoted && line[at..].starts_with("%%") {
            return &line[..at];
        }
    }
    line
}

/// What follows `keyword`, trimmed, if `line` starts with it in any case and has white space after
/// it.
pub fn after_keyword<'a>(line: &'a str, keyword: &str) -> Option<&'a str> {
    let (word, rest) = line.split_at_checked(keyword.len())?;
    let is_keyword =
        word.eq_ignore_ascii_case(keyword) && rest.starts_with(|c: char| c.is_ascii_whitespace());
    is_keyword.then(|| rest.trim())
}

/// `text` with every way to write a `<br>` tag replaced.
pub fn replace_breaks(text: &str, by: &str) -> String {
    let mut out = text.to_owned();
    if out.contains('<') {
        for tag in ["<br/>", "<br>", "<br />", "<BR/>", "<BR>", "<BR />"] {
            out = out.replace(tag, by);
        }
    }
    out
}

/// `text` without one pair of double quotes around it.
pub fn unquote(text: &str) -> &str {
    let inner = text
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'));
    inner.unwrap_or(text)
}

/// `text` with spaces after it up to `width` cells.
pub fn padded(text: &str, width: usize) -> String {
    text.to_owned() + &" ".repeat(width.saturating_sub(self::width(text)))
}

/// `text` in the middle of `width` cells. An odd space goes to the right.
pub fn centered(text: &str, width: usize) -> String {
    let free = width.saturating_sub(self::width(text));
    [&" ".repeat(free / 2), text, &" ".repeat(free - free / 2)].concat()
}

/// The start of `text` that fits in `width` cells, and `…`.
pub fn ellipsis(text: &str, width: usize) -> String {
    fitting(text, width).to_owned() + "…"
}

/// `text`, or its start and `…` when it has more than `width` cells.
pub fn shortened(text: &str, width: usize) -> String {
    if self::width(text) <= width {
        text.to_owned()
    } else {
        ellipsis(text, width.saturating_sub(1))
    }
}

/// The longest start of `text` that fits in `width` cells.
pub fn fitting(text: &str, width: usize) -> &str {
    let mut used = 0;
    let end = text.char_indices().find(|(_, c)| {
        used += c.width().unwrap_or(1);
        used > width
    });
    &text[..end.map_or(text.len(), |(at, _)| at)]
}

/// The places of `keys` from the smallest key to the largest; equal ones stay in order. Every sort
/// goes through here, because the program gets a copy of the sorting code for each kind of item.
pub fn rising(keys: impl IntoIterator<Item = usize>) -> impl Iterator<Item = usize> {
    let mut places: Vec<(usize, usize)> = keys.into_iter().zip(0..).collect();
    places.sort_unstable();
    places.into_iter().map(|(_, place)| place)
}

/// The widest line as `mermaid-text` measures it: character by character, without the escape
/// sequences of links.
pub fn visible_width(text: &str) -> usize {
    let by_character = |piece: &str| piece.chars().map(char_width).sum();
    let lines = text.lines();
    lines
        .map(|line| width_without_escapes(line, false, by_character))
        .max()
        .unwrap_or(0)
}

/// The widest line as the screen of KISS measures it.
pub fn shown_width(text: &str) -> usize {
    let lines = text.lines();
    lines
        .map(|line| width_without_escapes(line, true, width))
        .max()
        .unwrap_or(0)
}

/// Sums the widths of the pieces between escape sequences.
fn width_without_escapes(line: &str, strict: bool, measure: impl Fn(&str) -> usize) -> usize {
    let mut sum = 0;
    let mut rest = line;
    while let Some((before, after)) = rest.split_once('\x1b') {
        sum += measure(before);
        rest = &after[escape_len(after, strict)..];
    }
    sum + measure(rest)
}

/// The length of an escape sequence without its first character. Unless `strict`, an escape that is
/// not followed by a backslash ends an operating system command, too.
fn escape_len(text: &str, strict: bool) -> usize {
    let Some(kind) = text.chars().next() else {
        return 0;
    };
    let mut end = kind.len_utf8();
    if kind == '[' {
        let last = text[end..].find(|c| ('@'..='~').contains(&c));
        return last.map_or(text.len(), |at| end + at + 1);
    }
    if kind != ']' && !(strict && kind == '_') {
        return end;
    }
    while let Some(at) = text[end..].find(['\x07', '\x1b']) {
        end += at + 1;
        if text.as_bytes()[end - 1] == 7 {
            return end;
        }
        if text[end..].starts_with('\\') {
            return end + 1;
        }
        if !strict {
            return end;
        }
    }
    text.len()
}
