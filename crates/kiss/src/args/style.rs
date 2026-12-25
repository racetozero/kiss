//! Styles for a terminal. Texts are built with their escape sequences in
//! place, and [`plain`] takes them out for other outputs.

use std::fmt::{self, Display};

pub const ERROR: &str = "\x1b[1m\x1b[31merror:\x1b[0m";

pub struct Styled<T>(&'static str, T);

impl<T: Display> Display for Styled<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}\x1b[0m", self.0, self.1)
    }
}

pub fn bold<T: Display>(text: T) -> Styled<T> {
    Styled("\x1b[1m", text)
}

pub fn heading<T: Display>(text: T) -> Styled<T> {
    Styled("\x1b[1m\x1b[4m", text)
}

pub fn valid<T: Display>(text: T) -> Styled<T> {
    Styled("\x1b[32m", text)
}

pub fn invalid<T: Display>(text: T) -> Styled<T> {
    Styled("\x1b[33m", text)
}

/// Where a byte stands in an escape sequence.
#[derive(Clone, Copy, PartialEq)]
enum Sequence {
    Outside,
    /// After the escape character.
    Start,
    /// After a byte that announces one more, as in `ESC ( B`.
    Charset,
    /// `ESC [`, up to its letter.
    Control,
    /// `ESC ]`, up to a bell.
    Title,
    /// Other strings, up to the 8-bit terminator.
    String,
}

/// `text` without escape sequences and without control characters other than
/// line breaks and tabs. The user's words can contain them too.
pub fn plain(text: &str) -> String {
    let is_shown = |byte: u8| {
        (byte >= b' ' && byte != 0x7f) || matches!(byte, b'\n' | b'\t' | b'\r' | b'\x0c')
    };
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while !rest.is_empty() {
        let shown = rest.bytes().take_while(|byte| is_shown(*byte)).count();
        out.push_str(&rest[..shown]);
        let mut state = Sequence::Outside;
        // Hidden bytes end where text starts again. A line break inside of a
        // sequence is text.
        let hidden = rest.bytes().skip(shown).position(|byte| {
            let after = match (state, byte) {
                (_, 0x18 | 0x1a) => Sequence::Outside,
                (_, 0x1b) => Sequence::Start,
                (Sequence::Start, b'[') => Sequence::Control,
                (Sequence::Start, b']') => Sequence::Title,
                (Sequence::Start, b'P' | b'X' | b'^' | b'_') => Sequence::String,
                (Sequence::Start, b' '..=b'/') => Sequence::Charset,
                (Sequence::Start | Sequence::Charset, b'0'..=b'~')
                | (Sequence::Control, b'@'..=b'~')
                | (Sequence::Title, 0x07)
                | (Sequence::String, 0x9c) => Sequence::Outside,
                _ => state,
            };
            let before = std::mem::replace(&mut state, after);
            match before {
                // A byte that continues a character starts no text.
                Sequence::Outside => is_shown(byte) && !(0x80..0xc0).contains(&byte),
                Sequence::Start | Sequence::Charset | Sequence::Control => {
                    byte < b' ' && is_shown(byte)
                }
                Sequence::Title | Sequence::String => false,
            }
        });
        rest = hidden.map_or("", |hidden| &rest[shown + hidden..]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_drops_styles_and_control_characters_but_keeps_lines() {
        assert_eq!(plain(&format!("{} b\n\tc", bold("a"))), "a b\n\tc");
        assert_eq!(plain("\x1b]0;title\x07x\x01y\x7fz"), "xyz");
        assert_eq!(plain("\x1b[31mé\x1b[0m"), "é");
        assert_eq!(plain("\x1b[3\nx"), "\nx");
    }
}
