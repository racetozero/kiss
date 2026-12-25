//! The lines of a file that a pattern finds, by the rules of `grep-searcher`.
//!
//! This reads a file with one or two calls where that crate needs four, and it keeps one matcher for
//! each thread, so that threads do not wait for the state of a shared one.

use grep_matcher::{LineMatchKind, Matcher as _};
use grep_regex::{RegexMatcher, RegexMatcherBuilder};
use memchr::{memchr, memchr_iter, memrchr};
use std::fs::File;
use std::io::{self, Read as _};

const READ: usize = 64 * 1024;
/// How much of a file is searched at once, so that a long line or a large file costs few steps.
const WINDOW: usize = 128 * 1024;
/// Room for a window, the read that passes its end, and the start of a line from before it.
const BUFFER: usize = WINDOW + 2 * READ;

/// A pattern for the lines of files.
pub(super) struct LinePattern {
    /// Decides whether a line matches.
    matcher: RegexMatcher,
    /// Finds the next line that can match in a text of many lines. A pattern with an anchor for the
    /// start or the end of the text has none, because each line is a text of its own.
    finder: Option<RegexMatcher>,
}

impl LinePattern {
    pub fn new(pattern: &str, ignore_case: bool, literal: bool) -> Result<Self, grep_regex::Error> {
        let mut builder = RegexMatcherBuilder::new();
        builder.case_insensitive(ignore_case).fixed_strings(literal);
        let matcher = builder.build(pattern)?;
        let has_anchor = !literal
            && regex_syntax::parse(pattern)
                .map_or(true, |hir| hir.properties().look_set().contains_anchor());
        // This one never crosses a line end, so it can look for the rarest text in the pattern.
        let finder = (!has_anchor)
            .then(|| builder.line_terminator(Some(b'\n')).build(pattern).ok())
            .flatten();
        Ok(Self { matcher, finder })
    }
}

/// Searches one file after the other.
pub(super) struct LineSearch {
    pattern: LinePattern,
    data: Vec<u8>,
}

impl LineSearch {
    pub fn new(pattern: &LinePattern) -> Self {
        Self {
            pattern: LinePattern {
                matcher: pattern.matcher.clone(),
                finder: pattern.finder.clone(),
            },
            data: vec![0; BUFFER],
        }
    }

    /// Calls `found` with the number and the text of each matching line, line feed included, until
    /// it answers false. A matching line that is not UTF-8 ends the search too.
    pub fn search(
        &mut self,
        mut file: File,
        mut found: impl FnMut(&RegexMatcher, u64, &str) -> bool,
    ) -> io::Result<()> {
        let mut data = std::mem::take(&mut self.data);
        let result = self.search_with(&mut data, &mut file, &mut found);
        // A few files have lines of megabytes. The next files do without so much memory.
        data.truncate(BUFFER);
        data.shrink_to(BUFFER);
        self.data = data;
        result
    }

    fn search_with(
        &self,
        data: &mut Vec<u8>,
        file: &mut File,
        found: &mut impl FnMut(&RegexMatcher, u64, &str) -> bool,
    ) -> io::Result<()> {
        // `data[..len]` is what was read and not yet searched.
        let (mut len, mut is_end, mut is_start) = (0, false, true);
        let mut number = 1;
        while !is_end {
            let wanted = len + WINDOW;
            while !is_end && len < wanted {
                is_end = read_more(file, data, &mut len)?;
            }
            let mut from = 0;
            if std::mem::take(&mut is_start) && len >= 3 {
                if matches!(data[..2], [0xFF, 0xFE] | [0xFE, 0xFF]) {
                    while !is_end {
                        is_end = read_more(file, data, &mut len)?;
                    }
                    *data = from_utf16(&data[..len]).into_bytes();
                    len = data.len();
                } else if data.starts_with(b"\xEF\xBB\xBF") {
                    from = 3;
                }
            }
            // Only whole lines are searched, and the rest waits for more of the file.
            let end = if is_end {
                len
            } else {
                memrchr(b'\n', &data[from..len]).map_or(from, |at| from + at + 1)
            };
            let whole = &data[from..end];
            let (mut counted, mut at) = (0, 0);
            while let Some(line) = self.next_line(whole, at) {
                number += memchr_iter(b'\n', &whole[counted..line.start]).count() as u64;
                (counted, at) = (line.start, line.end);
                let Ok(text) = std::str::from_utf8(&whole[line]) else {
                    return Ok(());
                };
                if !found(&self.pattern.matcher, number, text) {
                    return Ok(());
                }
            }
            if !is_end {
                number += memchr_iter(b'\n', &whole[counted..]).count() as u64;
                data.copy_within(end..len, 0);
                len -= end;
            }
        }
        Ok(())
    }

    /// The next matching line that starts at `at` or later.
    fn next_line(&self, text: &[u8], mut at: usize) -> Option<std::ops::Range<usize>> {
        while at < text.len() {
            let (hit, is_sure) = match &self.pattern.finder {
                Some(finder) => match finder.find_candidate_line(&text[at..]) {
                    Ok(Some(LineMatchKind::Confirmed(hit))) => (at + hit, true),
                    Ok(Some(LineMatchKind::Candidate(hit))) => (at + hit, false),
                    _ => return None,
                },
                None => (at, false),
            };
            let start = memrchr(b'\n', &text[..hit]).map_or(0, |feed| feed + 1);
            if start == text.len() {
                return None; // a match of nothing behind the last line
            }
            let end = memchr(b'\n', &text[hit..]).map_or(text.len(), |feed| hit + feed + 1);
            let line = &text[start..end];
            let line = line.strip_suffix(b"\n").unwrap_or(line);
            if is_sure || self.pattern.matcher.is_match(line).unwrap_or(false) {
                return Some(start..end);
            }
            at = end;
        }
        None
    }
}

/// Reads the next part of a file behind `data[..len]`, and answers whether the file ends there.
fn read_more(file: &mut File, data: &mut Vec<u8>, len: &mut usize) -> io::Result<bool> {
    if data.len() < *len + READ {
        data.resize(*len + READ, 0);
    }
    let count = loop {
        match file.read(&mut data[*len..*len + READ]) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            result => break result?,
        }
    };
    *len += count;
    // A regular file of macOS gives everything it has. Linux has files that do not, below /proc.
    Ok(count == 0 || (cfg!(target_os = "macos") && count < READ))
}

/// The text of a UTF-16 file, with U+FFFD for each broken unit. The first mark says the order of the
/// bytes, and a second one counts for nothing either.
fn from_utf16(bytes: &[u8]) -> String {
    let (mark, mut rest) = bytes.split_at(2);
    rest = rest.strip_prefix(mark).unwrap_or(rest);
    let (units, odd) = rest.as_chunks::<2>();
    let units = units.iter().map(|unit| {
        if mark == [0xFF, 0xFE] {
            u16::from_le_bytes(*unit)
        } else {
            u16::from_be_bytes(*unit)
        }
    });
    let mut text: String = char::decode_utf16(units)
        .map(|unit| unit.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect();
    if !odd.is_empty() {
        text.push(char::REPLACEMENT_CHARACTER);
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &[u8], pattern: &str) -> Vec<(u64, String)> {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("file");
        std::fs::write(&path, text).unwrap();
        let mut search = LineSearch::new(&LinePattern::new(pattern, false, false).unwrap());
        let mut all = Vec::new();
        let file = File::open(path).unwrap();
        search
            .search(file, |_, number, line| {
                all.push((number, line.to_owned()));
                true
            })
            .unwrap();
        all
    }

    #[test]
    fn lines_have_their_numbers_over_several_windows() {
        let text: String = (1..=60_000)
            .map(|at| format!("line {at} of many\n"))
            .collect();
        assert!(text.len() > 3 * WINDOW);
        let found = lines(text.as_bytes(), "line [0-9]*999 of");
        assert_eq!(found.len(), 60);
        assert!(
            found
                .iter()
                .all(|(number, line)| *line == format!("line {number} of many\n"))
        );
    }

    #[test]
    fn a_line_longer_than_a_window_stays_whole() {
        let long = "x".repeat(2 * WINDOW);
        let found = lines(format!("a\n{long}needle\nb").as_bytes(), "needle");
        assert_eq!(
            (found.len(), found[0].0, found[0].1.len()),
            (1, 2, 2 * WINDOW + 7)
        );
    }

    #[test]
    fn every_line_is_a_text_of_its_own() {
        assert_eq!(lines(b"a\nb\n", r"a\sb"), []);
        assert_eq!(lines(b"\na b\n", r"^$"), [(1, "\n".to_owned())]);
        assert_eq!(lines(b"x a\n", r"a$"), [(1, "x a\n".to_owned())]);
        assert_eq!(lines(b"x\nab a\n", r"\ba\s*\b"), [(2, "ab a\n".to_owned())]);
        assert_eq!(lines(b"a\n\nb\n", r"[^x]*"), lines(b"a\n\nb\n", r"^"));
    }

    #[test]
    fn marks_and_broken_text() {
        assert_eq!(
            lines(b"\xEF\xBB\xBFneedle", "^needle"),
            [(1, "needle".to_owned())]
        );
        let wide: Vec<u8> = "\u{feff}né\nx"
            .encode_utf16()
            .flat_map(u16::to_be_bytes)
            .collect();
        assert_eq!(lines(&wide, "é"), [(1, "né\n".to_owned())]);
        assert_eq!(lines(b"\xFF needle\nneedle", "needle"), []);
    }
}
