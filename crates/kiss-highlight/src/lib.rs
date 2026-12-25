//! Syntax highlighting for the code blocks that KISS shows in the terminal.
//!
//! The definitions are the 228 Sublime Text syntaxes of `two-face` and two of its themes. The
//! parser follows `syntect` and the matcher follows Oniguruma, so the output equals theirs byte for
//! byte, but in a small part of the time and memory. `oracle/` holds the program that packs the
//! definitions and the one that proves the equality.

#![forbid(unsafe_code)]

mod charset;
mod data;
mod matcher;
mod parser;
mod pattern;
mod program;
mod regexes;
mod span;
mod styles;
mod syntax;
mod table;

use parser::Parser;

use std::ops::Range;
use styles::{Stack, Styles};

/// Larger code is shown plain.
const MOST_BYTES: usize = 512 * 1024;
const MOST_LINES: usize = 10_000;
const MOST_LINE_BYTES: usize = 4 * 1024;

/// Bounds on what a highlighter keeps. Plans grow with the texts that patterns must repeat, such as
/// the names of here-documents, and stacks with the nesting of the code. A run over 1,657 real
/// files in 110 syntaxes and both themes reaches one of the bounds once.
const MOST_PLANS: usize = 6_000;
const MOST_STACKS: usize = 60_000;

/// The colors of the code. The themes are in this order in the data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Theme {
    /// Catppuccin Mocha, for dark terminals.
    Dark,
    /// Catppuccin Latte, for light terminals.
    Light,
}

/// Highlights code, and keeps what it has decoded and compiled for the next block. The first block
/// of a language pays for its definition.
pub struct Highlighter {
    parser: Parser,
    styles: [Option<Styles>; 2],
}

impl Default for Highlighter {
    fn default() -> Self {
        Highlighter {
            parser: Parser::new(),
            styles: [None, None],
        }
    }
}

impl Highlighter {
    /// Returns the lines of `code`, each with `indent` before it and with the terminal's escape
    /// sequences for the colors. `language` is a file extension or the name of a language.
    ///
    /// Returns `None` if no language has that name, or if the code is larger than 512 KiB, 10,000
    /// lines or 4 KiB in one line.
    pub fn highlight(
        &mut self,
        code: &str,
        language: &str,
        theme: Theme,
        indent: &str,
    ) -> Option<Vec<String>> {
        if code.len() > MOST_BYTES
            || code.lines().count() > MOST_LINES
            || code.split('\n').any(|line| line.len() > MOST_LINE_BYTES)
        {
            return None;
        }
        let stacks: usize = self.styles.iter().flatten().map(Styles::len).sum();
        if self.parser.plans.len() > MOST_PLANS || stacks > MOST_STACKS {
            *self = Highlighter::default();
        }
        let syntax = self.parser.syntaxes.data.syntax_for(language)?;
        let mut state = self.parser.start(syntax);
        let data = &self.parser.syntaxes.data;
        let styles = self.styles[theme as usize].get_or_insert_with(|| Styles::new(data, theme));
        let mut stack = Stack::default();
        // The syntaxes expect the newline at the end of a line.
        let mut text = String::new();
        let mut out = String::new();
        let lines = code.trim_end_matches('\n').split('\n');
        lines
            .map(|line| {
                text.clear();
                text.push_str(line);
                text.push('\n');
                self.parser.parse_line(&mut state, &text)?;
                out.clear();
                out.push_str(indent);
                let mut span = |range: Range<usize>, styles: &Styles, stack: &Stack| {
                    let end = range.end.min(line.len());
                    if range.start < end {
                        out.push_str(styles.escape(stack));
                        out.push_str(&line[range.start..end]);
                        out.push_str("\x1b[0m");
                    }
                };
                let mut at = 0;
                for &(place, change) in &self.parser.changes {
                    let place = place as usize;
                    if place > at {
                        span(at..place, styles, &stack);
                        at = place;
                    }
                    if !styles.apply(change, &mut stack, &self.parser.syntaxes.scopes) {
                        // syntect drops the rest of a line that restores scopes which nothing
                        // cleared.
                        at = text.len();
                        break;
                    }
                }
                span(at..text.len(), styles, &stack);
                Some(out.as_str().to_owned())
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn highlight(code: &str, language: &str, theme: Theme) -> Option<Vec<String>> {
        Highlighter::default().highlight(code, language, theme, "")
    }

    #[test]
    fn code_gets_colors() {
        let lines = highlight("fn main() { let answer = 42; }", "rust", Theme::Dark);
        let lines = lines.expect("the syntax exists");
        assert_eq!(lines.len(), 1);
        assert!(lines[0].starts_with(
            "\x1b[38;2;203;166;247mfn\x1b[0m\x1b[38;2;205;214;244m \x1b[0m\
             \x1b[38;2;137;180;250m\x1b[3mmain\x1b[0m"
        ));
    }

    #[test]
    fn the_light_theme_has_other_colors_and_the_indent_has_none() {
        let mut highlighter = Highlighter::default();
        let lines = highlighter.highlight("fn", "rs", Theme::Light, "  ");
        let expected = "  \x1b[38;2;136;57;239mfn\x1b[0m".to_owned();
        assert_eq!(lines, Some(vec![expected]));
    }

    #[test]
    fn code_past_the_limits_stays_plain() {
        let line = "x".repeat(4096);
        let is_shown = |code: &str| highlight(code, "txt", Theme::Dark).is_some();
        assert!(is_shown(&line));
        assert!(!is_shown(&format!("{line}x")));
        assert!(!is_shown(&format!("a\n{line}x\nb")));
        assert!(is_shown(&"a\n".repeat(10_000)));
        assert!(!is_shown(&"a\n".repeat(10_001)));
    }

    #[test]
    fn trailing_newlines_give_no_lines_and_empty_code_gives_one() {
        let lines = highlight("a\n\nb\n\n\n", "txt", Theme::Dark).expect("the syntax exists");
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[1], "");
        assert_eq!(
            highlight("", "rust", Theme::Dark),
            Some(vec![String::new()])
        );
    }

    const MIXED: &str = r##"<html><script>let a = `x ${1 + 2}`; /* open
still */ f("</b>")</script>
<style>a:hover { color: red }</style>
<?php echo <<<EOT
 a $x
EOT; ?>
```"##;

    #[test]
    fn one_pass_per_line_finds_what_one_search_per_pattern_finds() {
        let mut fast = Highlighter::default();
        let mut slow = Highlighter::default();
        slow.parser.exactly = true;
        let (open, close) = ("[(".repeat(60), ")]".repeat(60));
        let deep = format!("{open}1, \"x\"{close}; x = {{a: 1}}");
        for language in ["html", "php", "ts", "md", "rb", "py", "scala", "yaml"] {
            for code in [MIXED, &deep] {
                let expected = slow.highlight(code, language, Theme::Light, "");
                assert!(expected.is_some());
                assert_eq!(fast.highlight(code, language, Theme::Light, ""), expected);
            }
        }
    }

    #[test]
    fn a_highlighter_that_has_grown_too_large_starts_over() {
        let mut highlighter = Highlighter::default();
        let lines = highlighter.highlight(MIXED, "html", Theme::Dark, "");
        while highlighter.parser.plans.len() <= MOST_PLANS {
            let copy = highlighter.parser.plans[0].clone();
            highlighter.parser.plans.push(copy);
        }
        assert_eq!(highlighter.highlight(MIXED, "html", Theme::Dark, ""), lines);
        assert!(highlighter.parser.plans.len() < 100);
    }
}
