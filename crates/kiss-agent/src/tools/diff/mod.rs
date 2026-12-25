//! The unified diff of the edit tool.
//!
//! It gives what `TextDiff::from_lines` and `unified_diff` of the crate `similar` 3.2 give, which
//! has six algorithms and half a megabyte of code. This is the one that kiss uses.

mod myers;
mod ops;

use ops::{Tag, compact, group, merge};
use std::collections::HashMap;
use std::fmt::Write as _;

/// How many equal lines a hunk shows around a change.
const CONTEXT: usize = 3;

/// The patch, which is empty when nothing changed, and the 1-based line of the first change in the
/// new text.
pub(super) fn unified_diff(path: &str, old: &str, new: &str) -> (String, Option<usize>) {
    let (old, new) = (lines(old), lines(new));
    // Equal lines get the same number, so that the diff compares integers.
    let mut numbers: HashMap<&str, u32> = HashMap::with_capacity(old.len());
    let mut number = |line| {
        let next = numbers.len() as u32;
        *numbers.entry(line).or_insert(next)
    };
    let old_ids: Vec<u32> = old.iter().copied().map(&mut number).collect();
    let new_ids: Vec<u32> = new.iter().copied().map(&mut number).collect();
    let mut ops = myers::diff(&old_ids, &new_ids);
    compact(&mut ops, &old_ids, &new_ids);
    let ops = merge(&ops);

    let first_changed = ops
        .iter()
        .find(|op| op.tag != Tag::Equal)
        .map(|op| op.new_at + 1);
    let mut patch = String::new();
    for hunk in group(ops, CONTEXT) {
        let (Some(first), Some(last)) = (hunk.first(), hunk.last()) else {
            continue;
        };
        if patch.is_empty() {
            let _ = write!(patch, "--- a/{path}\n+++ b/{path}\n");
        }
        let _ = writeln!(
            patch,
            "@@ -{} +{} @@",
            range(first.old_at, last.old_at + last.old_len),
            range(first.new_at, last.new_at + last.new_len)
        );
        for op in &hunk {
            let mark = if op.tag == Tag::Equal { ' ' } else { '-' };
            for line in &old[op.old_at..op.old_at + op.old_len] {
                push_line(&mut patch, mark, line);
            }
            if op.tag != Tag::Equal {
                for line in &new[op.new_at..op.new_at + op.new_len] {
                    push_line(&mut patch, '+', line);
                }
            }
        }
    }
    (patch, first_changed)
}

/// Splits after each `\n`, `\r\n` and `\r`.
fn lines(text: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut rest = text;
    while let Some(at) = memchr::memchr2(b'\n', b'\r', rest.as_bytes()) {
        let len = at + if rest[at..].starts_with("\r\n") { 2 } else { 1 };
        let (line, after) = rest.split_at(len);
        lines.push(line);
        rest = after;
    }
    if !rest.is_empty() {
        lines.push(rest);
    }
    lines
}

/// `12` for one line, `12,3` otherwise, and the line before for an empty range.
fn range(from: usize, to: usize) -> String {
    match to - from {
        0 => format!("{from},0"),
        1 => format!("{}", from + 1),
        len => format!("{},{len}", from + 1),
    }
}

fn push_line(patch: &mut String, mark: char, line: &str) {
    patch.push(mark);
    patch.push_str(line);
    if !line.ends_with(['\n', '\r']) {
        patch.push_str("\n\\ No newline at end of file\n");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn far_changes_get_their_own_hunks() {
        let old: String = (1..=20).map(|line| format!("line {line}\n")).collect();
        let new = old
            .replace("line 3\n", "line three\n")
            .replace("line 18\n", "")
            + "end";
        assert_eq!(
            unified_diff("f", &old, &new),
            (
                "--- a/f\n+++ b/f\n@@ -1,6 +1,6 @@\n line 1\n line 2\n-line 3\n+line three\n line 4\n line 5\n line 6\n@@ -15,6 +15,6 @@\n line 15\n line 16\n line 17\n-line 18\n line 19\n line 20\n+end\n\\ No newline at end of file\n"
                    .into(),
                Some(3)
            )
        );
        assert_eq!(unified_diff("f", &old, &old), (String::new(), None));
        let (patch, first) = unified_diff("f", "", "a\r\nb\rc\n");
        assert_eq!(first, Some(1));
        assert!(patch.ends_with("@@ -0,0 +1,3 @@\n+a\r\n+b\r+c\n"));
    }

    /// Each patch must turn the old text into the new one, whatever path the search takes.
    #[test]
    fn every_diff_rebuilds_both_texts() {
        let mut state = 7u64;
        let mut next = |limit: usize| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (state >> 33) as usize % limit
        };
        for round in 0..300 {
            let names = [2, 5, 40, 4000][round % 4];
            let mut text =
                |len: usize| -> Vec<u32> { (0..len).map(|_| next(names) as u32).collect() };
            let old = text([0, 3, 40, 700, 1500][round % 5]);
            let mut new = text([0, 4, 60, 900][round % 4]);
            if round % 3 > 0 {
                let from = next(old.len() + 1);
                new.splice(0..0, old[from..].iter().copied());
            }
            let mut ops = myers::diff(&old, &new);
            compact(&mut ops, &old, &new);
            let ops = merge(&ops);
            let (mut old_at, mut new_at) = (0, 0);
            for op in &ops {
                assert_eq!((op.old_at, op.new_at), (old_at, new_at), "round {round}");
                if op.tag == Tag::Equal {
                    assert_eq!(
                        old[old_at..old_at + op.old_len],
                        new[new_at..new_at + op.new_len]
                    );
                }
                old_at += op.old_len;
                new_at += op.new_len;
            }
            assert_eq!((old_at, new_at), (old.len(), new.len()));
        }
    }
}
