//! A backtracking matcher for look-around and references to groups, which no automaton matches.
//!
//! It answers what the crate `fancy-regex` answers. A part that needs no such thing and that ends
//! the search goes to the engine of the crate `regex`, which never tries a text twice. The rest
//! gives up when it tries too much.

use crate::mask::{Mark, MarkKind};
use crate::pattern::{TooHard, build, contains};
use regex_automata::meta::Regex;
use regex_automata::util::look::{Look, LookMatcher};
use regex_automata::{Anchored, Input};
use regex_syntax::ast::{Ast, Flag, Flags, GroupKind, RepetitionKind, RepetitionRange};
use regex_syntax::hir::translate::TranslatorBuilder;
use regex_syntax::hir::{Class, ClassUnicode, ClassUnicodeRange, Hir, HirKind};

enum Op {
    Accept,
    Text(Box<str>),
    Set(ClassUnicode),
    Look(Look),
    Save(usize),
    /// Tries the next operation, and this one when that fails.
    Split(usize),
    Jump(usize),
    /// Goes on at `exit` when nothing was taken since the register was saved, so that a loop over
    /// empty text ends.
    Moved {
        register: usize,
        exit: usize,
    },
    /// The body follows, up to an `Accept` just before `end`.
    LookAround {
        is_behind: bool,
        is_negated: bool,
        /// The most bytes that the body takes, when that is known.
        longest: Option<usize>,
        end: usize,
    },
    Back {
        numbers: Vec<u32>,
        is_folded: bool,
    },
    /// Everything up to the `Accept` that would follow.
    Rest(Regex),
}

pub(crate) struct Backtracker {
    ops: Vec<Op>,
    /// Two registers for each group, then one for each loop.
    registers: usize,
    /// A reference to a group that took no part matches nothing in JavaScript and fails in Rust.
    is_ecma: bool,
}

const UNSET: usize = usize::MAX;
const MAX_OPS: usize = 1 << 20;
const MAX_TRIES: usize = 1_000_000;

struct Compiler<'a> {
    ops: Vec<Op>,
    registers: usize,
    marks: &'a [Mark],
    has_references: bool,
    /// The flags in force, and whether they fold case.
    translator: TranslatorBuilder,
    is_folded: bool,
}

impl Backtracker {
    /// `None` when the pattern is too large.
    pub(crate) fn new(ast: &Ast, marks: &[Mark], is_ecma: bool) -> Option<Self> {
        let has_references = marks.iter().any(|m| matches!(m.kind, MarkKind::Back(_)));
        let mut compiler = Compiler {
            ops: Vec::new(),
            registers: if has_references {
                group_count(ast) * 2
            } else {
                0
            },
            marks,
            has_references,
            translator: TranslatorBuilder::new(),
            is_folded: false,
        };
        compiler.node(ast, true)?;
        compiler.push(Op::Accept)?;
        Some(Self {
            ops: compiler.ops,
            registers: compiler.registers,
            is_ecma,
        })
    }

    pub(crate) fn is_match(&self, text: &str) -> Result<bool, TooHard> {
        let mut search = Search {
            ops: &self.ops,
            is_ecma: self.is_ecma,
            text,
            registers: vec![UNSET; self.registers],
            tries: 0,
        };
        let starts = text.char_indices().map(|(at, _)| at);
        for start in starts.chain([text.len()]) {
            if search.run(0, start, None)? {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

/// How many groups `ast` has, counting the whole pattern as one.
fn group_count(ast: &Ast) -> usize {
    match ast {
        Ast::Group(group) => {
            let own = group.capture_index().map_or(1, |index| index as usize + 1);
            own.max(group_count(&group.ast))
        }
        Ast::Repetition(repetition) => group_count(&repetition.ast),
        Ast::Alternation(branches) => branches.asts.iter().map(group_count).max().unwrap_or(1),
        Ast::Concat(parts) => parts.asts.iter().map(group_count).max().unwrap_or(1),
        _ => 1,
    }
}

impl Compiler<'_> {
    /// Adds an operation and answers its place.
    fn push(&mut self, op: Op) -> Option<usize> {
        self.ops.push(op);
        (self.ops.len() <= MAX_OPS).then_some(self.ops.len() - 1)
    }

    fn is_plain(&self, ast: &Ast) -> bool {
        !self.marks.iter().any(|mark| mark.is_in(ast))
    }

    fn set_flags(&mut self, flags: &Flags) {
        let translator = &mut self.translator;
        if let Some(on) = flags.flag_state(Flag::CaseInsensitive) {
            translator.case_insensitive(on);
            self.is_folded = on;
        }
        if let Some(on) = flags.flag_state(Flag::MultiLine) {
            translator.multi_line(on);
        }
        if let Some(on) = flags.flag_state(Flag::DotMatchesNewLine) {
            translator.dot_matches_new_line(on);
        }
        if let Some(on) = flags.flag_state(Flag::CRLF) {
            translator.crlf(on);
        }
    }

    fn translate(&self, ast: &Ast) -> Option<Hir> {
        self.translator.build().translate("", ast).ok()
    }

    /// Adds the operations for `ast`. `is_last` says that only an `Accept` follows, for which it
    /// does not matter where the match ends.
    fn node(&mut self, ast: &Ast, is_last: bool) -> Option<()> {
        let can_delegate = is_last && !self.has_references;
        if can_delegate && self.is_plain(ast) {
            return self.rest(std::slice::from_ref(ast));
        }
        match ast {
            Ast::Empty(_) => {}
            Ast::Flags(set) => self.set_flags(&set.flags),
            Ast::Group(group) => {
                if let Some(mark) = Mark::of(ast, self.marks) {
                    return self.marked(mark, &group.ast);
                }
                let before = (self.translator.clone(), self.is_folded);
                if let GroupKind::NonCapturing(flags) = &group.kind {
                    self.set_flags(flags);
                }
                match group.capture_index() {
                    Some(index) if self.has_references => {
                        self.push(Op::Save(index as usize * 2))?;
                        self.node(&group.ast, false)?;
                        self.push(Op::Save(index as usize * 2 + 1))?;
                    }
                    _ => self.node(&group.ast, is_last)?,
                }
                (self.translator, self.is_folded) = before;
            }
            Ast::Concat(concat) => {
                let parts = &concat.asts;
                let marked = parts.iter().rposition(|part| !self.is_plain(part));
                let tail = if can_delegate {
                    marked.map_or(0, |last| last + 1)
                } else {
                    parts.len()
                };
                for (index, part) in parts[..tail].iter().enumerate() {
                    self.node(part, is_last && index + 1 == parts.len())?;
                }
                if tail < parts.len() {
                    self.rest(&parts[tail..])?;
                }
            }
            Ast::Alternation(alternation) => {
                let mut exits = Vec::new();
                for (index, branch) in alternation.asts.iter().enumerate() {
                    if index + 1 == alternation.asts.len() {
                        self.node(branch, is_last)?;
                    } else {
                        let split = self.push(Op::Accept)?;
                        self.node(branch, is_last)?;
                        exits.push(self.push(Op::Accept)?);
                        self.ops[split] = Op::Split(self.ops.len());
                    }
                }
                for exit in exits {
                    self.ops[exit] = Op::Jump(self.ops.len());
                }
            }
            Ast::Repetition(repetition) => {
                let (min, max) = match &repetition.op.kind {
                    RepetitionKind::ZeroOrOne => (0, Some(1)),
                    RepetitionKind::ZeroOrMore => (0, None),
                    RepetitionKind::OneOrMore => (1, None),
                    RepetitionKind::Range(range) => match *range {
                        RepetitionRange::Exactly(count) => (count, Some(count)),
                        RepetitionRange::AtLeast(min) => (min, None),
                        RepetitionRange::Bounded(min, max) => (min, Some(max)),
                    },
                };
                self.repeat(&repetition.ast, min, max)?;
            }
            _ => {
                let hir = self.translate(ast)?;
                self.push(match hir.into_kind() {
                    HirKind::Empty => return Some(()),
                    HirKind::Literal(bytes) => Op::Text(std::str::from_utf8(&bytes.0).ok()?.into()),
                    HirKind::Class(Class::Unicode(class)) => Op::Set(class),
                    HirKind::Look(look) => Op::Look(Look::from_repr(look.as_repr())?),
                    _ => return None,
                })?;
            }
        }
        Some(())
    }

    fn repeat(&mut self, body: &Ast, min: u32, max: Option<u32>) -> Option<()> {
        for _ in 0..min {
            self.node(body, false)?;
        }
        if let Some(max) = max {
            let mut splits = Vec::new();
            for _ in min..max {
                splits.push(self.push(Op::Accept)?);
                self.node(body, false)?;
            }
            for split in splits {
                self.ops[split] = Op::Split(self.ops.len());
            }
            return Some(());
        }
        let register = self.registers;
        self.registers += 1;
        let split = self.push(Op::Accept)?;
        self.push(Op::Save(register))?;
        self.node(body, false)?;
        let moved = self.push(Op::Accept)?;
        self.push(Op::Jump(split))?;
        let exit = self.ops.len();
        self.ops[moved] = Op::Moved { register, exit };
        self.ops[split] = Op::Split(exit);
        Some(())
    }

    fn marked(&mut self, mark: &MarkKind, body: &Ast) -> Option<()> {
        match *mark {
            MarkKind::Back(ref numbers) => {
                self.push(Op::Back {
                    numbers: numbers.clone(),
                    is_folded: self.is_folded,
                })?;
            }
            MarkKind::LookAround {
                is_behind,
                is_negated,
            } => {
                let before = (self.translator.clone(), self.is_folded);
                let plain = Some(body).filter(|body| is_behind && self.is_plain(body));
                let plain = plain.and_then(|body| self.translate(body));
                let longest = plain.and_then(|hir| hir.properties().maximum_len());
                let start = self.push(Op::Accept)?;
                // A look-behind has to end where it stands, so the engine cannot match its rest.
                self.node(body, !is_behind)?;
                self.push(Op::Accept)?;
                self.ops[start] = Op::LookAround {
                    is_behind,
                    is_negated,
                    longest,
                    end: self.ops.len(),
                };
                (self.translator, self.is_folded) = before;
            }
        }
        Some(())
    }

    fn rest(&mut self, parts: &[Ast]) -> Option<()> {
        let mut hirs = Vec::with_capacity(parts.len());
        for part in parts {
            if let Ast::Flags(set) = part {
                self.set_flags(&set.flags);
            }
            hirs.push(self.translate(part)?);
        }
        let hir = Hir::concat(hirs);
        let op = match hir.kind() {
            HirKind::Empty => Op::Accept,
            _ => Op::Rest(build(&hir)?),
        };
        self.push(op).map(drop)
    }
}

/// What to take back when the search fails.
enum Undo {
    Go { op: usize, at: usize },
    Register { register: usize, value: usize },
}

struct Search<'a> {
    ops: &'a [Op],
    is_ecma: bool,
    text: &'a str,
    registers: Vec<usize>,
    tries: usize,
}

impl Search<'_> {
    /// Runs from `op` at `at`. With `must_end` a match counts only when it ends there. The
    /// registers keep what a match saved, and are as before when there is none.
    fn run(&mut self, op: usize, at: usize, must_end: Option<usize>) -> Result<bool, TooHard> {
        let mut undo = Vec::new();
        let (mut op, mut at) = (op, at);
        let (ops, text) = (self.ops, self.text);
        loop {
            let rest = &text[at..];
            let goes_on = match &ops[op] {
                Op::Accept => {
                    if must_end.is_none_or(|end| end == at) {
                        return Ok(true);
                    }
                    false
                }
                Op::Rest(regex) => {
                    let input = Input::new(text).range(at..).anchored(Anchored::Yes);
                    if regex.is_match(input) {
                        return Ok(true);
                    }
                    false
                }
                Op::Text(wanted) => {
                    at += wanted.len();
                    op += 1;
                    rest.starts_with(&**wanted)
                }
                Op::Set(class) => match rest.chars().next() {
                    Some(c) => {
                        at += c.len_utf8();
                        op += 1;
                        contains(class, c)
                    }
                    None => false,
                },
                Op::Look(look) => {
                    op += 1;
                    LookMatcher::new().matches(*look, text.as_bytes(), at)
                }
                Op::Save(register) => {
                    let value = std::mem::replace(&mut self.registers[*register], at);
                    undo.push(Undo::Register {
                        register: *register,
                        value,
                    });
                    op += 1;
                    true
                }
                Op::Split(second) => {
                    undo.push(Undo::Go { op: *second, at });
                    op += 1;
                    true
                }
                Op::Jump(to) => {
                    op = *to;
                    true
                }
                Op::Moved { register, exit } => {
                    op = if self.registers[*register] == at {
                        *exit
                    } else {
                        op + 1
                    };
                    true
                }
                &Op::LookAround {
                    is_behind,
                    is_negated,
                    longest,
                    end,
                } => {
                    let before = self.registers.clone();
                    let found = if is_behind {
                        self.ends_at(op + 1, at, longest)?
                    } else {
                        self.run(op + 1, at, None)?
                    };
                    if is_negated {
                        self.registers = before;
                    } else {
                        let changed = before.into_iter().enumerate();
                        undo.extend(
                            changed
                                .filter(|(register, value)| self.registers[*register] != *value)
                                .map(|(register, value)| Undo::Register { register, value }),
                        );
                    }
                    op = end;
                    found != is_negated
                }
                Op::Back { numbers, is_folded } => {
                    let group = numbers.iter().find_map(|number| {
                        let from = self.registers[*number as usize * 2];
                        let to = self.registers[*number as usize * 2 + 1];
                        (from != UNSET && to != UNSET).then_some(from..to.max(from))
                    });
                    op += 1;
                    match group {
                        None => self.is_ecma,
                        Some(group) => match same_text(&text[group], rest, *is_folded) {
                            Some(length) => {
                                at += length;
                                true
                            }
                            None => false,
                        },
                    }
                }
            };
            if goes_on {
                continue;
            }
            loop {
                match undo.pop() {
                    None => return Ok(false),
                    Some(Undo::Register { register, value }) => self.registers[register] = value,
                    Some(Undo::Go { op: next, at: back }) => {
                        (op, at) = (next, back);
                        break;
                    }
                }
            }
            self.tries += 1;
            if self.tries > MAX_TRIES {
                return Err(TooHard);
            }
        }
    }

    /// Whether the body at `op` matches some text of up to `longest` bytes that ends at `end`.
    fn ends_at(&mut self, op: usize, end: usize, longest: Option<usize>) -> Result<bool, TooHard> {
        let text = self.text;
        let first = longest.map_or(0, |longest| end.saturating_sub(longest));
        let starts = (first..=end).rev().filter(|at| text.is_char_boundary(*at));
        for start in starts {
            // Without a limit all of the text before each place is tried again.
            self.tries += usize::from(longest.is_none());
            if self.run(op, start, Some(end))? {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

/// The length of the text at the start of `rest` that repeats `group`.
fn same_text(group: &str, rest: &str, is_folded: bool) -> Option<usize> {
    if !is_folded {
        return rest.starts_with(group).then_some(group.len());
    }
    let mut following = rest.chars();
    for wanted in group.chars() {
        let c = following.next()?;
        if c != wanted {
            let mut variants = ClassUnicode::new([ClassUnicodeRange::new(wanted, wanted)]);
            variants.case_fold_simple();
            if !contains(&variants, c) {
                return None;
            }
        }
    }
    Some(rest.len() - following.as_str().len())
}
