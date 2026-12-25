//! Runs compiled patterns: a backtracking machine that finds what Oniguruma finds.
//!
//! Oniguruma gives up on a match after ten million steps backward, and real code gets there. The
//! machine therefore counts the steps that Oniguruma would take, also those that a look at the next
//! character saves.

use crate::charset::{END, Sets, byte_at, byte_before, char_at, is_ascii_word, width};
use crate::pattern::{FOREVER, Place};
use crate::program::{NO_LIMIT, Op, Program, Programs};
use crate::table::column;

/// One thing to undo or try when a match fails, newest last.
#[derive(Clone, Copy)]
enum Choice {
    Try {
        pc: u32,
        at: u32,
    },
    /// The branch at `place` in the list of the instruction `pc`, and those after it.
    Branch {
        pc: u32,
        at: u32,
        place: u32,
    },

    /// Give one character back to instruction `pc`, down to `least`.
    Shorter {
        pc: u32,
        at: u32,
        least: u32,
    },
    /// Let instruction `pc` take one more character, `left` at most.
    Longer {
        pc: u32,
        at: u32,
        left: u32,
    },
    /// Try the look-behind at `pc` from `width` characters back.
    Wider {
        pc: u32,
        at: u32,
        width: u32,
    },
    Slot {
        slot: u32,
        value: u32,
    },
    /// An open `(?>`, `(?=` or `(?<=`. `outer` is the one around it.
    Mark {
        outer: u32,
        at: u32,
    },
    /// An open `(?!`, which succeeds when it is reached again.
    NotMark {
        outer: u32,
        at: u32,
        next: u32,
    },
    Frame(u32),
}

/// A call of a group: where to go on, and the call around it.
#[derive(Clone, Copy)]
struct Frame {
    back: u32,
    outer: u32,
    depth: u32,
    /// The slot with the start of the called group, and what the caller had there.
    open: u32,
    started: u32,
}

/// Working storage of the matcher, reused for every search.
#[derive(Default)]
pub struct Matcher {
    choices: Vec<Choice>,
    frames: Vec<Frame>,
    /// Places of the groups, two for each, then counters. All are [`NOWHERE`] before an attempt.
    slots: Vec<u32>,
    /// The number of groups of the last match, or 0 if there is nothing left of it in `slots`.
    groups: usize,
}

/// The result of trying a pattern at one place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tried {
    Matches,
    Fails,
    /// Oniguruma gives up here and ends the whole search without a match.
    GaveUp,
}

const NOWHERE: u32 = u32::MAX;
/// Oniguruma gives up after this many steps backward.
const MOST_RETRIES: u32 = 10_000_000;
/// After this many, it is worth a look whether the text can match at all.
const DOUBTFUL_RETRIES: u32 = 2_000;
/// Oniguruma's limit on calls inside calls.
const MOST_CALLS: u32 = 20;

impl Matcher {
    /// The place of a group in the last match. Group 0 is the whole match.
    pub fn group(&self, number: usize) -> Option<(u32, u32)> {
        if number >= self.groups {
            return None;
        }
        self.span(number)
    }

    /// The text of a group in the last match, or `None` if the pattern has no such group.
    pub fn text<'a>(&self, number: usize, text: &'a str) -> Option<&'a str> {
        (number < self.groups).then(|| match self.span(number) {
            Some((from, to)) => &text[from as usize..to as usize],
            None => "",
        })
    }

    /// Where the last match ends.
    pub fn end(&self) -> usize {
        self.slots[1] as usize
    }

    fn span(&self, group: usize) -> Option<(u32, u32)> {
        let (from, to) = (self.slots[group * 2], self.slots[group * 2 + 1]);
        (from != NOWHERE && to != NOWHERE).then_some((from, to))
    }

    /// The places of all groups in the last match, to bring back with `restore`.
    pub fn places(&self) -> &[u32] {
        &self.slots[..self.groups * 2]
    }

    pub fn restore(&mut self, places: &[u32]) {
        self.slots[..places.len()].copy_from_slice(places);
        self.groups = places.len() / 2;
    }

    fn set(&mut self, slot: u32, value: u32) {
        let old = std::mem::replace(&mut self.slots[slot as usize], value);
        self.choices.push(Choice::Slot { slot, value: old });
    }

    /// Drops the choices from `mark` on, but keeps what must still be undone.
    fn cut(&mut self, mark: usize) {
        let mut kept = mark;
        for i in mark + 1..self.choices.len() {
            if matches!(self.choices[i], Choice::Slot { .. } | Choice::Frame(_)) {
                self.choices[kept] = self.choices[i];
                kept += 1;
            }
        }
        self.choices.truncate(kept);
    }

    /// Tries a match that starts at `start`. `from` is where the search began.
    pub fn try_at(
        &mut self,
        programs: &Programs,
        program: &Program,
        text: &str,
        from: usize,
        start: usize,
    ) -> Tried {
        let Programs {
            sets,
            ops,
            bytes,
            firsts,
            tables,
            ways,
            ..
        } = programs;
        if self.groups > 0 {
            self.slots.fill(NOWHERE);
            self.groups = 0;
        }
        if self.slots.len() < program.slots as usize {
            self.slots.resize(program.slots as usize, NOWHERE);
        }
        self.choices.clear();
        self.frames.clear();
        let mut retries = 0;
        let mut limit = DOUBTFUL_RETRIES;
        let mut pc = program.entry as usize;
        let mut at = start;
        let mut mark = NOWHERE;
        let mut frame = NOWHERE;
        'step: loop {
            // An instruction that succeeds sets `at` and goes on in the loop; one that fails ends
            // this block with the number of steps back that Oniguruma takes for it.
            let steps = 'fail: {
                match ops[pc] {
                    Op::Fail => break 'fail 1,
                    Op::Match => {
                        self.slots[0] = start as u32;
                        self.slots[1] = at as u32;
                        self.groups = program.groups as usize;
                        return Tried::Matches;
                    }
                    Op::Byte(byte) => {
                        if text.as_bytes().get(at) != Some(&byte) {
                            break 'fail 1;
                        }
                        at += 1;
                    }
                    Op::Bytes(span) => {
                        let wanted = &bytes[span.range()];
                        // The texts are short, and most differ in the second byte.
                        let rest = &text.as_bytes()[at..];
                        if rest.len() < wanted.len()
                            || !wanted.iter().zip(rest).all(|(a, b)| a == b)
                        {
                            break 'fail 1;
                        }
                        at += wanted.len();
                    }
                    Op::One { set } => {
                        if !sets.has(sets[set], text, at) {
                            break 'fail 1;
                        }
                        at += width(byte_at(text, at));
                    }
                    Op::Run { set, min, max } => {
                        let (end, count) = take(sets, set, text, at, max);
                        if count < u32::from(min) {
                            break 'fail 1;
                        }
                        at = end;
                    }
                    Op::Greedy {
                        set,
                        min,
                        max,
                        follow,
                    } => {
                        let (end, count) = take(sets, set, text, at, max);
                        if count < u32::from(min) {
                            break 'fail 1;
                        }
                        let least = (0..min).fold(at, |at, _| at + width(byte_at(text, at)));
                        at = end;
                        if end > least {
                            self.choices.push(Choice::Shorter {
                                pc: pc as u32,
                                at: end as u32,
                                least: least as u32,
                            });
                        }
                        let next = &firsts[follow];
                        if !next.bytes.has(byte_at(text, end)) {
                            break 'fail next.fails;
                        }
                    }
                    Op::Lazy { set, min, max, .. } => {
                        let (end, count) = take(sets, set, text, at, min);
                        if count < u32::from(min) {
                            break 'fail 1;
                        }
                        let left = match max {
                            NO_LIMIT => FOREVER,
                            _ => u32::from(max - min),
                        };
                        if left > 0 {
                            self.choices.push(Choice::Longer {
                                pc: pc as u32,
                                at: end as u32,
                                left,
                            });
                        }
                        at = end;
                    }
                    Op::Jump(to) => {
                        pc = to as usize;
                        continue 'step;
                    }
                    Op::Fork {
                        first,
                        second,
                        first_needs,
                        second_needs,
                    } => {
                        let next = byte_at(text, at);
                        let (a, b) = (&firsts[first_needs], &firsts[second_needs]);
                        let can_second = b.bytes.has(next);
                        if !can_second {
                            retries += b.fails;
                        }
                        if a.bytes.has(next) {
                            if can_second {
                                self.choices.push(Choice::Try {
                                    pc: second,
                                    at: at as u32,
                                });
                            }
                            pc = first as usize;
                        } else if can_second {
                            retries += a.fails;
                            pc = second as usize;
                        } else {
                            break 'fail a.fails;
                        }
                        continue 'step;
                    }
                    Op::Branch { table, ways: first } => {
                        let table = &tables[table as usize];
                        let list = table.list(column(byte_at(text, at)));
                        let list = list.unwrap_or_default();
                        let fails = table.number(list).map_or(0, u32::from);
                        let Some(way) = table.number(list + 1) else {
                            break 'fail fails;
                        };
                        retries += fails;
                        if table.number(list + 2).is_some() {
                            self.choices.push(Choice::Branch {
                                pc: pc as u32,
                                at: at as u32,
                                place: list as u32 + 2,
                            });
                        }
                        pc = ways[first as usize + usize::from(way)] as usize;
                        continue 'step;
                    }

                    Op::Save { slot } | Op::Stand { slot } => self.set(slot, at as u32),
                    Op::At(place) => {
                        if !stands_at(sets, place, text, from, at) {
                            break 'fail 1;
                        }
                    }
                    Op::Zero { slot } => self.set(slot, 0),
                    Op::Count {
                        slot,
                        min,
                        max,
                        body,
                    } => {
                        let count = self.slots[slot as usize];
                        if count < max {
                            self.set(slot, count + 1);
                            if count < min {
                                pc = body as usize;
                                continue 'step;
                            }
                        } else if let Op::Fork { first, second, .. } = ops[pc + 1] {
                            pc = if first == body { second } else { first } as usize;
                            continue 'step;
                        }
                    }
                    Op::Stood { slot, exit } => {
                        if self.slots[slot as usize] as usize == at {
                            pc = exit as usize;
                            continue 'step;
                        }
                    }
                    Op::Open => {
                        let outer = std::mem::replace(&mut mark, self.choices.len() as u32);
                        let at = at as u32;
                        self.choices.push(Choice::Mark { outer, at });
                    }
                    Op::OpenNot { next } => {
                        let outer = std::mem::replace(&mut mark, self.choices.len() as u32);
                        let at = at as u32;
                        self.choices.push(Choice::NotMark { outer, at, next });
                    }
                    Op::OpenBehind { min, max } => {
                        let outer = std::mem::replace(&mut mark, self.choices.len() as u32);
                        let place = at as u32;
                        self.choices.push(Choice::Mark { outer, at: place });
                        let Some(back) = step_back(text, at, min) else {
                            break 'fail 1;
                        };
                        if min < max {
                            self.choices.push(Choice::Wider {
                                pc: pc as u32,
                                at: place,
                                width: min + 1,
                            });
                        }
                        at = back;
                    }
                    op @ (Op::CloseAtomic | Op::CloseAhead | Op::CloseBehind) => {
                        if let Choice::Mark { outer, at: opened } = self.choices[mark as usize] {
                            if matches!(op, Op::CloseBehind) && opened as usize != at {
                                break 'fail 1;
                            }
                            if matches!(op, Op::CloseAhead) {
                                at = opened as usize;
                            }
                            self.cut(mark as usize);
                            mark = outer;
                        }
                    }
                    Op::CloseNot => {
                        if let Choice::NotMark { outer, .. } = self.choices[mark as usize] {
                            self.cut(mark as usize);
                            mark = outer;
                        }
                        break 'fail 1;
                    }
                    Op::AheadOne { set, wanted } => {
                        if sets.has(sets[set], text, at) != wanted {
                            break 'fail 1;
                        }
                    }
                    Op::BehindOne { set, wanted } => {
                        let found = step_back(text, at, 1)
                            .is_some_and(|back| sets.has(sets[set], text, back));
                        if found != wanted {
                            break 'fail 1;
                        }
                    }
                    Op::BehindBytes {
                        bytes: span,
                        wanted,
                    } => {
                        if text.as_bytes()[..at].ends_with(&bytes[span.range()]) != wanted {
                            break 'fail 1;
                        }
                    }
                    Op::Again { slot, folded } => {
                        let group = self.span(slot as usize / 2);
                        let end = group.and_then(|(a, b)| {
                            let wanted = text.get(a as usize..b as usize)?;
                            again(sets, wanted, text, at, folded)
                        });
                        let Some(end) = end else {
                            break 'fail 1;
                        };
                        at = end;
                    }
                    Op::Close { slot, open } => {
                        self.set(slot, self.slots[open as usize]);
                        self.set(slot + 1, at as u32);
                    }
                    Op::Call { to, open } => {
                        let depth = self.frames.get(frame as usize).map_or(0, |f| f.depth);
                        if depth == MOST_CALLS {
                            break 'fail 1;
                        }
                        self.choices.push(Choice::Frame(frame));
                        let outer = std::mem::replace(&mut frame, self.frames.len() as u32);
                        self.frames.push(Frame {
                            back: pc as u32 + 1,
                            outer,
                            depth: depth + 1,
                            open,
                            started: self.slots[open as usize],
                        });
                        pc = to as usize;
                        continue 'step;
                    }
                    Op::Return => {
                        let done = self.frames[frame as usize];
                        self.choices.push(Choice::Frame(frame));
                        self.set(done.open, done.started);
                        frame = done.outer;
                        pc = done.back as usize;
                        continue 'step;
                    }
                }
                pc += 1;
                continue 'step;
            };
            retries += steps;
            // Undo until there is something else to try.
            loop {
                let Some(top) = self.choices.pop() else {
                    return Tried::Fails;
                };
                match top {
                    Choice::Try {
                        pc: next,
                        at: place,
                    } => {
                        pc = next as usize;
                        at = place as usize;
                        break;
                    }
                    Choice::Branch {
                        pc: owner,
                        at: place,
                        place: next,
                    } => {
                        let Op::Branch { table, ways: first } = ops[owner as usize] else {
                            continue;
                        };
                        let table = &tables[table as usize];
                        let Some(way) = table.number(next as usize) else {
                            continue;
                        };
                        if table.number(next as usize + 1).is_some() {
                            self.choices.push(Choice::Branch {
                                pc: owner,
                                at: place,
                                place: next + 1,
                            });
                        }
                        pc = ways[first as usize + usize::from(way)] as usize;
                        at = place as usize;
                        break;
                    }

                    Choice::Shorter {
                        pc: owner,
                        at: place,
                        least,
                    } => {
                        let Op::Greedy { follow, .. } = ops[owner as usize] else {
                            continue;
                        };
                        let follow = &firsts[follow];
                        let mut place = place as usize;
                        let mut found = false;
                        while !found && place > least as usize {
                            place = text.floor_char_boundary(place - 1);
                            found = follow.bytes.has(byte_at(text, place));
                            if !found {
                                retries += follow.fails;
                            }
                        }
                        if place > least as usize {
                            self.choices.push(Choice::Shorter {
                                pc: owner,
                                at: place as u32,
                                least,
                            });
                        }
                        if found {
                            pc = owner as usize + 1;
                            at = place;
                            break;
                        }
                    }
                    Choice::Longer {
                        pc: owner,
                        at: place,
                        mut left,
                    } => {
                        let Op::Lazy { set, follow, .. } = ops[owner as usize] else {
                            continue;
                        };
                        let follow = &firsts[follow];
                        let mut place = place as usize;
                        let mut found = false;
                        while !found && left > 0 && sets.has(sets[set], text, place) {
                            place += width(byte_at(text, place));
                            if left != FOREVER {
                                left -= 1;
                            }
                            found = follow.bytes.has(byte_at(text, place));
                            if !found {
                                retries += follow.fails;
                            }
                        }
                        if found {
                            if left > 0 {
                                self.choices.push(Choice::Longer {
                                    pc: owner,
                                    at: place as u32,
                                    left,
                                });
                            }
                            pc = owner as usize + 1;
                            at = place;
                            break;
                        }
                    }
                    Choice::Wider {
                        pc: owner,
                        at: place,
                        width,
                    } => {
                        let Op::OpenBehind { max, .. } = ops[owner as usize] else {
                            continue;
                        };
                        if let Some(back) = step_back(text, place as usize, width) {
                            if width < max {
                                self.choices.push(Choice::Wider {
                                    pc: owner,
                                    at: place,
                                    width: width + 1,
                                });
                            }
                            pc = owner as usize + 1;
                            at = back;
                            break;
                        }
                    }
                    Choice::Slot { slot, value } => self.slots[slot as usize] = value,
                    Choice::Mark { outer, .. } => mark = outer,
                    Choice::NotMark {
                        outer,
                        at: place,
                        next,
                    } => {
                        mark = outer;
                        pc = next as usize;
                        at = place as usize;
                        break;
                    }
                    Choice::Frame(outer) => frame = outer,
                }
            }
            if retries >= limit {
                limit = MOST_RETRIES;
                let hopeless = || !text.as_bytes()[start..].contains(&program.must);
                if retries >= MOST_RETRIES || program.must != 0 && hopeless() {
                    // Leave the slots clean, as a failed attempt does.
                    self.slots.fill(NOWHERE);
                    return Tried::GaveUp;
                }
            }
        }
    }
}

fn stands_at(sets: &Sets, place: Place, text: &str, from: usize, at: usize) -> bool {
    let rest = &text.as_bytes()[at..];
    let is_word_edge = || match (byte_before(text, at), byte_at(text, at)) {
        (before @ ..=END, next @ ..=END) => is_ascii_word(before) != is_ascii_word(next),
        _ => {
            let before = step_back(text, at, 1);
            before.is_some_and(|before| sets.is_word(text, before)) != sets.is_word(text, at)
        }
    };
    match place {
        Place::LineStart => at == 0 || !rest.is_empty() && text.as_bytes()[at - 1] == b'\n',
        Place::LineEnd => matches!(rest, [] | [b'\n', ..]),
        Place::TextStart => at == 0,
        Place::TextEnd => rest.is_empty(),
        Place::LastLineEnd => matches!(rest, [] | [b'\n']),
        Place::SearchStart => at == from,
        Place::WordEdge => is_word_edge(),
        Place::NotWordEdge => !is_word_edge(),
    }
}

/// Takes up to `max` characters of `set` from `at` on. Returns the end and the number taken.
#[inline]
fn take(sets: &Sets, set: u32, text: &str, at: usize, max: u16) -> (usize, u32) {
    let set = sets[set];
    let max = if max == NO_LIMIT {
        u32::MAX
    } else {
        max.into()
    };
    let (mut at, mut count) = (at, 0);
    while count < max {
        let byte = byte_at(text, at);
        if !set.bytes.has(byte) || byte >= END && !sets.has(set, text, at) {
            break;
        }
        at += width(byte);
        count += 1;
    }
    (at, count)
}

/// The place `count` characters before `at`, unless the text is too short.
fn step_back(text: &str, at: usize, count: u32) -> Option<usize> {
    (0..count).try_fold(at, |at, _| {
        Some(text.floor_char_boundary(at.checked_sub(1)?))
    })
}

/// The end of a copy of `wanted` at `at`, unless there is no copy.
fn again(sets: &Sets, wanted: &str, text: &str, at: usize, folded: bool) -> Option<usize> {
    if !folded {
        let found = text.as_bytes()[at..].starts_with(wanted.as_bytes());
        return found.then_some(at + wanted.len());
    }
    let mut at = at;
    for a in wanted.chars() {
        let b = (at < text.len()).then(|| char_at(text, at))?;
        if !sets.is_same_letter(a.into(), b) {
            return None;
        }
        at += width(byte_at(text, at));
    }
    Some(at)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::Data;
    use crate::pattern::Result;

    /// The places of the groups of the first match, as `0-3 1-2 none`, or `no match`.
    fn spans(pattern: &str, text: &str) -> String {
        try_spans(pattern, text).expect("the pattern compiles")
    }

    fn try_spans(pattern: &str, text: &str) -> Result<String> {
        let mut programs = Programs::new(Data::load().1);
        let mut matcher = Matcher::default();
        let program = programs.compile(pattern, true)?;
        let places = (0..=text.len()).filter(|&at| text.is_char_boundary(at));
        let tried = places
            .map(|at| matcher.try_at(&programs, &program, text, 0, at))
            .find(|tried| *tried != Tried::Fails);
        if tried != Some(Tried::Matches) {
            return Ok("no match".into());
        }
        let groups = (0..program.groups as usize).map(|number| match matcher.group(number) {
            Some((from, to)) => format!("{from}-{to}"),
            None => "none".into(),
        });
        Ok(groups.collect::<Vec<_>>().join(" "))
    }

    #[test]
    fn line_anchors_know_the_last_newline() {
        assert_eq!(spans("^", "a\n"), "0-0");
        assert_eq!(spans("a\\n^", "a\n"), "no match");
        assert_eq!(spans("a$", "a\nb"), "0-1");
        assert_eq!(spans("\\n$", "a\n"), "1-2");
        assert_eq!(spans("a\\Z", "a\n"), "0-1");
        assert_eq!(spans("a\\z", "a\n"), "no match");
    }

    #[test]
    fn escapes_have_the_meaning_of_oniguruma() {
        assert_eq!(spans("\\h+", "xyz1fG"), "3-5");
        assert_eq!(spans("[\\h&&[^0-9]]+", "12ab3"), "2-4");
        assert_eq!(spans("(?i)strasse", "Straße"), "0-7");
        assert_eq!(spans("(?i)K", "\u{212a}"), "0-3");
        assert_eq!(spans("[[:^ascii:]]+", "aéb"), "1-3");
        assert_eq!(spans("\\w+", " naïve_1 "), "1-9");
    }

    #[test]
    fn groups_choices_and_loops() {
        assert_eq!(spans("(a|ab)(c|bcd)?", "abcd"), "0-4 0-1 1-4");
        assert_eq!(spans("(?:(a)|b)*", "ab"), "0-2 0-1");
        assert_eq!(spans("(a*)+", "aa"), "0-2 2-2");
        assert_eq!(spans("(a|b*)*c", "aabbc"), "0-5 4-4");
        assert_eq!(spans("a{,2}", "aaa"), "0-2");
        assert_eq!(spans("(?:ab){2}?", "abab"), "0-4");
        assert_eq!(spans("a.*?c", "abcbc"), "0-3");
        assert_eq!(spans("a.*c", "abcbd"), "0-3");
        assert_eq!(spans("(?>a+)ab", "aaab"), "no match");
        assert_eq!(spans("a++b", "aaab"), "0-4");
    }

    #[test]
    fn options_in_a_group_reach_its_later_alternatives() {
        assert_eq!(spans("a(?i)b|c", "aC"), "0-2");
        assert_eq!(spans("(?:a(?i)b|c)d", "aBD"), "no match");
        assert_eq!(spans("(?x) a b # c\n  c", "abc"), "0-3");
        assert_eq!(spans("(?m:a.b)", "a\nb"), "0-3");
    }

    #[test]
    fn look_arounds() {
        assert_eq!(spans("(?<=ab|c)d", "abd"), "2-3");
        assert_eq!(spans("(?<!ab|c)d", "abdxd"), "4-5");
        assert_eq!(spans("(?<=a.{1,2})d", "abcd"), "3-4");
        assert_eq!(spans("(?=(a+))a", "aaa"), "0-1 0-3");
        assert_eq!(spans("(?!ab)a.", "abac"), "2-4");
    }

    #[test]
    fn back_references_and_calls() {
        assert_eq!(spans("(a|b)x\\1", "axbxb"), "2-5 2-3");
        assert_eq!(spans("(\\((?>[^()]+|\\g<1>)*\\))", "f(a(b)c)"), "1-8 1-8");
        assert_eq!(spans("(?<n>[ab])\\g<n>\\k<n>", "abb"), "0-3 1-2");
        // Oniguruma allows twenty calls inside each other.
        let nested = "(".repeat(21) + &")".repeat(21);
        assert_eq!(spans("(\\((?>[^()]+|\\g<1>)*\\))", &nested), "1-41 1-41");
    }

    #[test]
    fn a_hopeless_match_gives_up_like_oniguruma() {
        // Without the quote there is no match at all, and with it the first place takes too long.
        let pattern = "(?:[^}\"]+|\"\")+(?=\"(?!\"))";
        assert_eq!(spans(pattern, &("a".repeat(60) + "} \"")), "no match");
        assert_eq!(spans(pattern, "aaaa} \""), "5-6");
    }

    #[test]
    fn a_bad_pattern_says_what_is_wrong() {
        let error = try_spans("a(b", "").expect_err("the group is not closed");
        assert_eq!(error, "a group has no `)`");
    }
}
