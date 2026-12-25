//! The packed definitions: 228 syntaxes, two themes and the Unicode tables.
//!
//! `oracle/src/bin/pack.rs` writes the file. It holds records of variable-length numbers and text,
//! each compressed on its own, so that a syntax costs nothing before a block of code needs it. The
//! first record is the index: where the others are, the names of the languages, and what the patterns
//! need to know about ASCII.

use crate::charset::{Sets, Unicode};
use crate::span::Span;
use std::cell::LazyCell;

static PACKED: &[u8] = include_bytes!("../data/syntaxes.bin");
const BROKEN: &str = "the packed syntax definitions in this program are damaged";

/// Reads the numbers and texts of a record.
pub struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    pub fn new(record: &'a [u8]) -> Self {
        Reader(record)
    }

    /// Seven bits per byte, the lowest first; the high bit says that more follow.
    pub fn number(&mut self) -> u32 {
        let mut number = 0;
        for shift in (0..).step_by(7) {
            let (&byte, rest) = self.0.split_first().expect(BROKEN);
            self.0 = rest;
            number |= u32::from(byte & 127) << shift;
            if byte < 128 {
                break;
            }
        }
        number
    }

    pub fn text(&mut self, len: u32) -> &'a str {
        let (text, rest) = self.0.split_at(len as usize);
        self.0 = rest;
        std::str::from_utf8(text).expect(BROKEN)
    }

    /// Reads a count, and then that many items.
    pub fn list<T>(&mut self, mut item: impl FnMut(&mut Self) -> T) -> Vec<T> {
        (0..self.number()).map(|_| item(self)).collect()
    }
}

/// The index of the packed file.
pub struct Data {
    /// Where each record starts and ends, and its length when inflated.
    records: Vec<(usize, usize, usize)>,
    /// Lower-case names and file extensions of languages, sorted, and the syntax of each.
    languages: Vec<(Span, u32)>,
    names: String,
}

impl Data {
    /// Reads the index and the tables for sets of characters.
    pub fn load() -> (Data, Sets) {
        let size = |at: usize| {
            let bytes = PACKED[at..].first_chunk().expect(BROKEN);
            u32::from_le_bytes(*bytes) as usize
        };
        let mut end = 8 + size(0);
        let index = inflate(&PACKED[8..end], size(4));
        let mut index = Reader::new(&index);
        let records = index.list(|r| {
            let start = end;
            end += r.number() as usize;
            (start, end, r.number() as usize)
        });
        let mut names = String::new();
        let languages = index.list(|r| {
            let syntax = r.number();
            let len = r.number();
            let from = names.len() as u32;
            names.push_str(r.text(len));
            (Span { from, len }, syntax)
        });
        let mut data = Data {
            records,
            languages,
            names,
        };
        let (start, end, size) = data.records.pop().expect(BROKEN);
        let unicode = move || Unicode::read(&mut Reader::new(&inflate(&PACKED[start..end], size)));
        let sets = Sets::new(&mut index, LazyCell::new(Box::new(unicode)));
        (data, sets)
    }

    /// The record of a syntax, or of a theme after all syntaxes.
    pub fn record(&self, number: u32) -> Vec<u8> {
        let (start, end, size) = self.records[number as usize];
        inflate(&PACKED[start..end], size)
    }

    /// The syntax for a file extension, or else for the name of a language, in any case.
    pub fn syntax_for(&self, language: &str) -> Option<u32> {
        let language = language.to_ascii_lowercase();
        let place = self
            .languages
            .binary_search_by(|(name, _)| self.names[name.range()].cmp(&language));
        place.ok().map(|place| self.languages[place].1)
    }
}

fn inflate(packed: &[u8], size: usize) -> Vec<u8> {
    let mut out = vec![0; size];
    let input = std::iter::once(packed);
    let written =
        miniz_oxide::inflate::decompress_slice_iter_to_slice(&mut out, input, false, true);
    assert_eq!(written, Ok(size), "{BROKEN}");
    out
}

#[cfg(test)]
impl Data {
    /// The patterns of a syntax, for tests that look at every one.
    pub fn patterns(&self, syntax: u32) -> Vec<String> {
        let record = self.record(syntax);
        let r = &mut Reader::new(&record);
        r.number();
        r.list(crate::styles::Scope::read);
        let lengths = r.list(Reader::number);
        lengths.iter().map(|&len| r.text(len).to_owned()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_extension_wins_over_a_name_and_a_later_syntax_over_an_earlier_one() {
        // `fs` is F# and GLSL, `h` is C, C++ and Objective-C.
        let (data, _) = Data::load();
        assert_eq!(data.syntax_for("fs"), Some(139));
        assert_eq!(data.syntax_for("rust"), Some(75));
        assert_eq!(data.syntax_for("h"), Some(55));
    }

    #[test]
    fn a_language_is_an_extension_or_a_name_in_any_case() {
        let (data, _) = Data::load();
        for name in [
            "rs",
            "RS",
            "Rust",
            "c++",
            "C#",
            "objective-c",
            "Dockerfile",
            "json",
        ] {
            assert!(data.syntax_for(name).is_some(), "{name}");
        }
        for name in ["", "no-such-language", "\n", "rs\t"] {
            assert_eq!(data.syntax_for(name), None, "{name:?}");
        }
    }
}
