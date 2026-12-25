//! The colors of a stack of scopes, by the rules of `syntect`.
//!
//! A theme gives colors to selectors such as `string.quoted`, or to several such scopes that must
//! lie within each other. The most specific selector wins by a score. Code repeats few different
//! stacks, so each is worked out once and kept as a node in a tree.

use crate::Theme;
use crate::data::{Data, Reader};
use crate::span::Span;
use crate::syntax::{COUNT, NONE};
use crate::table::Map;
use std::fmt::Write;

/// Up to eight names of 16 bits each, the first name in the highest bits.
#[derive(Clone, Copy)]
pub struct Scope {
    names: u128,
    len: u32,
}

impl Scope {
    pub fn read(r: &mut Reader) -> Scope {
        let mut scope = Scope { names: 0, len: 0 };
        for _ in 0..r.number() {
            scope.len += 1;
            // Zero stands for no name, so names count from one.
            scope.names |= u128::from(r.number() + 1) << (128 - 16 * scope.len);
        }
        scope
    }

    /// Whether `self` is `prefix` or lies within it.
    fn is_within(self, prefix: Scope) -> bool {
        prefix.len == 0 || (self.names ^ prefix.names) >> (128 - 16 * prefix.len) == 0
    }
}

/// How much a selector scope of `len` names counts at place `depth` of a stack. The arithmetic is
/// syntect's: deep stacks lose precision and then reach infinity, and equal scores do not replace
/// each other.
fn weight(len: u32, depth: u32) -> f64 {
    f64::from(len) * f64::from(3 * depth).exp2()
}

/// A part of a style with the score of the selector that set it.
#[derive(Clone, Copy)]
struct Best {
    score: f64,
    value: u32,
}

impl Best {
    /// Takes `value` if it has a higher score.
    fn offer(&mut self, value: Option<u32>, score: f64) {
        if let Some(value) = value
            && score > self.score
        {
            *self = Best { score, value };
        }
    }
}

/// The text color as 0xRRGGBB, and the font: bold is 1, italic 2, underline 4.
#[derive(Clone, Copy)]
struct Style {
    color: Best,
    font: Best,
}

/// What a selector of a theme sets.
struct Selector {
    /// A run of [`Styles::prefixes`].
    scopes: Span,
    color: Option<u32>,
    font: Option<u32>,
}

/// The selectors that a scope can satisfy.
#[derive(Default)]
struct Matches {
    /// What the longest selectors of one scope set, with their lengths.
    color: Option<(u32, u32)>,
    font: Option<(u32, u32)>,
    /// The selectors of several scopes that can end with this one.
    paths: Vec<u16>,
}

/// A stack of scopes, as a way from the empty stack.
struct Path {
    parent: u32,
    scope: u32,
    depth: u32,
    /// By the selectors of one scope. What those of several scopes set is not passed on.
    style: Style,
    /// The escape sequences for the whole stack.
    escape: Box<str>,
}

pub const EMPTY_PATH: u32 = 0;

/// The colors of one theme.
pub struct Styles {
    /// Selectors of one scope come first, the longest of them before the others.
    selectors: Vec<Selector>,
    prefixes: Vec<Scope>,
    /// By the number of a scope.
    matches: Map<u32, Matches>,
    paths: Vec<Path>,
    children: Map<(u32, u32), u32>,
    /// For text without any scope at all, which syntect falls back to when a syntax ends more
    /// scopes than it began.
    bare: Box<str>,
}

/// A change of the stack of scopes.
#[derive(Clone, Copy)]
pub enum Change {
    Push(u32),
    Pop(u32),
    /// Put away this many scopes from the top.
    Clear(u32),
    Restore,
}

/// The stack of scopes at a place in a block of code.
#[derive(Default)]
pub struct Stack {
    path: u32,
    /// The syntax ended a scope that it never began.
    lost_base: bool,
    cleared: Vec<Vec<u32>>,
}

impl Styles {
    pub fn new(data: &Data, theme: Theme) -> Styles {
        let record = data.record(COUNT as u32 + theme as u32);
        let r = &mut Reader::new(&record);
        let best = |value| Best { score: -1.0, value };
        let color = r.number();
        let mut prefixes = Vec::new();
        Styles {
            selectors: r.list(|r| Selector {
                scopes: Span::append(&mut prefixes, &r.list(Scope::read)),
                color: r.number().checked_sub(1),
                font: r.number().checked_sub(1),
            }),
            prefixes,
            matches: Map::default(),
            paths: vec![Path {
                parent: NONE,
                scope: NONE,
                depth: 0,
                style: Style {
                    color: best(color),
                    font: best(0),
                },
                escape: escape(color, 0),
            }],
            children: Map::default(),
            bare: escape(0, 0),
        }
    }

    /// The number of different stacks seen.
    pub fn len(&self) -> usize {
        self.paths.len()
    }

    pub fn escape(&self, stack: &Stack) -> &str {
        if stack.path == EMPTY_PATH && stack.lost_base {
            &self.bare
        } else {
            &self.paths[stack.path as usize].escape
        }
    }

    /// Changes the stack. Returns false if there is nothing to restore.
    pub fn apply(&mut self, change: Change, stack: &mut Stack, scopes: &[Scope]) -> bool {
        match change {
            Change::Push(scope) => stack.path = self.push(scopes, stack.path, scope),
            Change::Pop(count) => {
                for _ in 0..count {
                    if stack.path == EMPTY_PATH {
                        stack.lost_base = true;
                        break;
                    }
                    stack.path = self.paths[stack.path as usize].parent;
                }
            }
            Change::Clear(count) => {
                let mut taken = Vec::new();
                while stack.path != EMPTY_PATH && taken.len() < count as usize {
                    let path = &self.paths[stack.path as usize];
                    taken.push(path.scope);
                    stack.path = path.parent;
                }
                stack.cleared.push(taken);
            }
            Change::Restore => {
                let Some(taken) = stack.cleared.pop() else {
                    return false;
                };
                for scope in taken.into_iter().rev() {
                    stack.path = self.push(scopes, stack.path, scope);
                }
            }
        }
        true
    }

    /// The stack that `scope` makes on top of `parent`.
    fn push(&mut self, scopes: &[Scope], parent: u32, scope: u32) -> u32 {
        if let Some(&path) = self.children.get(&(parent, scope)) {
            return path;
        }
        let Path { depth, style, .. } = self.paths[parent as usize];
        let mut stack = vec![scope];
        let mut up = parent;
        while up != EMPTY_PATH {
            let path = &self.paths[up as usize];
            stack.push(path.scope);
            up = path.parent;
        }
        stack.reverse();
        let matches = &*self
            .matches
            .entry(scope)
            .or_insert_with(|| matches(&self.selectors, &self.prefixes, scopes[scope as usize]));

        let mut style = style;
        if let Some((len, color)) = matches.color {
            style.color.offer(Some(color), weight(len, depth));
        }
        if let Some((len, font)) = matches.font {
            style.font.offer(Some(font), weight(len, depth));
        }
        let mut all = style;
        let mut others: Vec<u16> = stack
            .iter()
            .flat_map(|scope| &self.matches[scope].paths)
            .copied()
            .collect();
        others.sort_unstable();
        others.dedup();
        for other in others {
            let selector = &self.selectors[usize::from(other)];
            let stack = stack.iter().map(|&scope| scopes[scope as usize]);
            if let Some(score) = score(&self.prefixes[selector.scopes.range()], stack) {
                all.color.offer(selector.color, score);
                all.font.offer(selector.font, score);
            }
        }

        let path = self.paths.len() as u32;
        self.paths.push(Path {
            parent,
            scope,
            depth: depth + 1,
            style,
            escape: escape(all.color.value, all.font.value),
        });
        self.children.insert((parent, scope), path);
        path
    }
}

fn matches(selectors: &[Selector], prefixes: &[Scope], scope: Scope) -> Matches {
    let mut out = Matches::default();
    for (number, selector) in (0..).zip(selectors) {
        let prefixes = &prefixes[selector.scopes.range()];
        let Some(last) = prefixes.last().filter(|last| scope.is_within(**last)) else {
            continue;
        };
        if prefixes.len() > 1 {
            out.paths.push(number);
            continue;
        }
        let with_len = |value| (last.len, value);
        out.color = out.color.or(selector.color.map(with_len));
        out.font = out.font.or(selector.font.map(with_len));
    }
    out
}

/// The score of a selector of several scopes, if these occur in this order in `stack`, each at its
/// first chance.
fn score(prefixes: &[Scope], stack: impl Iterator<Item = Scope>) -> Option<f64> {
    let mut rest = prefixes.iter();
    let mut prefix = rest.next()?;
    let mut score = 0.0;
    for (depth, scope) in (0..).zip(stack) {
        if scope.is_within(*prefix) {
            score += weight(prefix.len, depth);
            match rest.next() {
                Some(next) => prefix = next,
                None => return Some(score),
            }
        }
    }
    None
}

/// The terminal's escape sequences for a style.
fn escape(color: u32, font: u32) -> Box<str> {
    let [_, red, green, blue] = color.to_be_bytes();
    let mut out = String::new();
    let _ = write!(out, "\x1b[38;2;{red};{green};{blue}m");
    for (bit, code) in [(1, "\x1b[1m"), (2, "\x1b[3m"), (4, "\x1b[4m")] {
        if font & bit != 0 {
            out.push_str(code);
        }
    }
    out.into()
}
