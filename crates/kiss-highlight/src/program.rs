//! Compiles parsed patterns to instructions for the matcher.
//!
//! Every instruction that offers a choice names what the next character must be for each way on, so
//! that most choices are decided at once and leave nothing to come back to.

use crate::charset::{ByteSet, CharSet, Interner, Sets};
use crate::pattern::{
    FOREVER, Facts, Greed, Node, Outline, Pattern, Place, Result, Side, add_fails,
};
use crate::span::Span;
use crate::table::{COLUMNS, Map, Table, byte_of};

/// One instruction. Numbers called `needs` or `follow` are places in [`Programs::firsts`].
#[derive(Clone, Copy)]
pub enum Op {
    Fail,
    Match,
    Byte(u8),
    Bytes(Span),
    One {
        set: u32,
    },
    /// As many characters of `set` as there are, and fewer if the rest fails.
    Greedy {
        set: u32,
        min: u16,
        max: u16,
        follow: u32,
    },
    /// As many as there are, and no other number.
    Run {
        set: u32,
        min: u16,
        max: u16,
    },
    Lazy {
        set: u32,
        min: u16,
        max: u16,
        follow: u32,
    },
    Jump(u32),
    /// Try `first`, then `second`.
    Fork {
        first: u32,
        second: u32,
        first_needs: u32,
        second_needs: u32,
    },
    /// Try every branch that `table` has for the next character. The places of the branches start
    /// at `ways` in [`Programs::ways`].
    Branch {
        table: u32,
        ways: u32,
    },

    Save {
        slot: u32,
    },
    At(Place),
    /// Set a counter to zero.
    Zero {
        slot: u32,
    },
    /// Run the body at `body` at least `min` and at most `max` times. A [`Op::Fork`] follows for
    /// the counts between.
    Count {
        slot: u32,
        min: u32,
        max: u32,
        body: u32,
    },
    /// Remember the place where a loop body starts, and leave the loop if it took no text.
    Stand {
        slot: u32,
    },
    Stood {
        slot: u32,
        exit: u32,
    },
    /// `(?>...)` and `(?=...)`: open, then close without or with a return to the start.
    Open,
    CloseAtomic,
    CloseAhead,
    /// `(?!...)`: if the body fails, go on at `next`.
    OpenNot {
        next: u32,
    },
    CloseNot,
    /// `(?<=...)`: the body must end here after `min` to `max` characters.
    OpenBehind {
        min: u32,
        max: u32,
    },
    CloseBehind,
    /// Look-arounds of one character and of plain text.
    AheadOne {
        set: u32,
        wanted: bool,
    },
    BehindOne {
        set: u32,
        wanted: bool,
    },
    BehindBytes {
        bytes: Span,
        wanted: bool,
    },
    Again {
        slot: u32,
        folded: bool,
    },
    /// The end of a group that is also called: its start is in `open`, because a call inside the
    /// group must not move it.
    Close {
        slot: u32,
        open: u32,
    },
    Call {
        to: u32,
        open: u32,
    },
    Return,
}

/// `max` of a loop over one set when it has no limit.
pub const NO_LIMIT: u16 = u16::MAX;

/// What the next character can be, and how often Oniguruma goes back to find out that it is
/// something else.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct First {
    pub bytes: ByteSet,
    pub fails: u32,
}

const ANYTHING: First = First {
    bytes: ByteSet::ANYTHING,
    fails: 0,
};

impl First {
    fn or(self, other: First) -> First {
        First {
            bytes: self.bytes | other.bytes,
            fails: self.fails + other.fails,
        }
    }

    /// Oniguruma looks ahead for a fixed character, and then does not go back.
    fn seen_ahead(self) -> First {
        let fails = if self.bytes.is_one_ascii() {
            0
        } else {
            self.fails
        };
        First { fails, ..self }
    }
}

/// A compiled pattern: a place in [`Programs::ops`] and what a search must know.
#[derive(Clone, Copy)]
pub struct Program {
    pub entry: u32,
    /// As in [`Facts`].
    pub must: u8,
    /// The number of groups, group 0 included. Each has two slots.
    pub groups: u32,
    pub slots: u32,
    pub keeps_groups: bool,
}

/// Every compiled pattern, in one piece of storage.
pub struct Programs {
    pub sets: Sets,
    pub ops: Vec<Op>,
    pub bytes: Vec<u8>,
    pub firsts: Interner<First>,
    /// For each next character, the failures that the table saves, then the numbers of the
    /// branches that it does not rule out.
    pub tables: Vec<Table>,
    /// Tables by the `firsts` of their branches.
    table_ids: Map<Vec<u32>, u32>,
    /// The places of the branches of every [`Op::Branch`].
    pub ways: Vec<u32>,
    /// The pattern that is being compiled.
    pattern: Pattern,
}

impl Programs {
    pub fn new(sets: Sets) -> Programs {
        Programs {
            sets,
            ops: Vec::new(),
            bytes: Vec::new(),
            firsts: Interner::default(),
            tables: Vec::new(),
            table_ids: Map::default(),
            ways: Vec::new(),
            pattern: Pattern::default(),
        }
    }

    /// Compiles `text`. Without `keep_groups`, groups are recorded only if the pattern refers to
    /// them.
    pub fn compile(&mut self, text: &str, keep_groups: bool) -> Result<Program> {
        let mut pattern = std::mem::take(&mut self.pattern);
        let program = pattern
            .parse(text, &mut self.sets)
            .map(|root| self.emit(&pattern, root, keep_groups));
        self.pattern = pattern;
        program
    }

    pub fn outline(&mut self, text: &str) -> Outline {
        Outline::new(text, &mut self.pattern, &mut self.sets)
    }

    fn emit(&mut self, pattern: &Pattern, root: u32, keep_groups: bool) -> Program {
        let mut keep_groups = keep_groups;
        let mut called = Vec::new();
        for node in &pattern.nodes {
            match *node {
                Node::Again { .. } => keep_groups = true,
                Node::Call { number } if !called.contains(&number) => called.push(number),
                _ => {}
            }
        }
        let entry = self.here();
        let mut compiler = Compiler {
            slots: (pattern.groups.len() * 2 + called.len()) as u32,
            programs: self,
            pattern,
            follows: Vec::new(),
            calls: Vec::new(),
            called,
            keep_groups,
        };
        compiler.emit(root, ANYTHING);
        compiler.op(Op::Match);
        compiler.link_calls();
        Program {
            entry,
            must: pattern.facts[root as usize].must,
            groups: pattern.groups.len() as u32,
            slots: compiler.slots,
            keeps_groups: keep_groups,
        }
    }

    fn here(&self) -> u32 {
        self.ops.len() as u32
    }

    /// The table for a choice between branches that start with `firsts`.
    fn table(&mut self, firsts: &[First]) -> u32 {
        let key: Vec<u32> = firsts.iter().map(|&first| self.firsts.id(first)).collect();
        if let Some(&table) = self.table_ids.get(&key) {
            return table;
        }
        let mut table = Table::new(COLUMNS);
        let any = firsts
            .iter()
            .fold(ByteSet::NONE, |any, first| any | first.bytes);
        let mut empty = None;
        for column in 0..COLUMNS {
            let byte = byte_of(column);
            if let Some(empty) = empty
                && !any.has(byte)
            {
                table.share(column, empty);
                continue;
            }
            let ruled_out = firsts.iter().filter(|first| !first.bytes.has(byte));
            let fails = ruled_out.fold(0, |all, first| add_fails(all, first.fails));
            let ways = (0..).zip(firsts);
            let ways = ways.filter(|(_, first)| first.bytes.has(byte));
            let list = std::iter::once(fails as u16).chain(ways.map(|(way, _)| way));
            let place = table.fill(column, list);
            if !any.has(byte) {
                empty = Some(place);
            }
        }
        debug_assert!(table.list(0).is_some(), "the lists fit in the table");
        self.tables.push(table);
        let table = self.tables.len() as u32 - 1;
        self.table_ids.insert(key, table);
        table
    }
}

struct Compiler<'a> {
    programs: &'a mut Programs,
    pattern: &'a Pattern,
    /// What can follow each part of the sequences being compiled.
    follows: Vec<First>,
    /// Calls to complete: the instruction and the number of the group.
    calls: Vec<(u32, u32)>,
    /// The numbers of called groups. The slots for their starts come after those of the groups.
    called: Vec<u32>,
    slots: u32,
    keep_groups: bool,
}

impl Compiler<'_> {
    fn here(&self) -> u32 {
        self.programs.here()
    }

    fn op(&mut self, op: Op) -> u32 {
        self.programs.ops.push(op);
        self.here() - 1
    }

    fn patch(&mut self, at: u32, op: Op) {
        self.programs.ops[at as usize] = op;
    }

    fn facts(&self, node: u32) -> Facts {
        self.pattern.facts[node as usize]
    }

    /// What the next character can be before `node`, if `follow` comes after it.
    fn first(&self, node: u32, follow: First) -> First {
        let facts = self.facts(node);
        let fails = if facts.pass == ByteSet::ANYTHING {
            add_fails(facts.fails, follow.fails)
        } else {
            facts.fails
        };
        First {
            bytes: facts.eat | facts.pass & follow.bytes,
            fails,
        }
    }

    /// The slot for the start of group `number`, if the pattern calls that group.
    fn open_slot(&self, number: u32) -> Option<u32> {
        let place = self.called.iter().position(|&n| n == number)?;
        Some((self.pattern.groups.len() * 2 + place) as u32)
    }

    /// Calls run a copy of the group that ends with [`Op::Return`]; copies can call each other.
    fn link_calls(&mut self) {
        let mut copies: Vec<Option<u32>> = vec![None; self.pattern.groups.len()];
        let mut next = 0;
        while let Some(&(place, number)) = self.calls.get(next) {
            next += 1;
            let to = copies[number as usize].unwrap_or_else(|| {
                let start = self.here();
                copies[number as usize] = Some(start);
                self.group(self.pattern.groups[number as usize], number, ANYTHING);
                self.op(Op::Return);
                start
            });
            let open = self.open_slot(number).unwrap_or_default();
            self.patch(place, Op::Call { to, open });
        }
    }

    fn group(&mut self, body: u32, number: u32, follow: First) {
        let slot = number * 2;
        if !self.keep_groups {
            self.emit(body, follow);
        } else if let Some(open) = self.open_slot(number) {
            self.op(Op::Save { slot: open });
            self.emit(body, follow);
            self.op(Op::Close { slot, open });
        } else {
            self.op(Op::Save { slot });
            self.emit(body, follow);
            self.op(Op::Save { slot: slot + 1 });
        }
    }

    /// Appends code for `node`; `follow` is what the character after it can be.
    fn emit(&mut self, node: u32, follow: First) {
        let pattern = self.pattern;
        match pattern.nodes[node as usize] {
            Node::Empty => {}
            Node::Text(text) => {
                if let [byte] = pattern.bytes[text.range()] {
                    self.op(Op::Byte(byte));
                } else {
                    let bytes = self.bytes(text);
                    self.op(Op::Bytes(bytes));
                }
            }
            Node::One { set } => {
                self.op(Op::One { set });
            }
            Node::Sequence(kids) => {
                let kids = &pattern.kids[kids.range()];
                let base = self.follows.len();
                let mut next = follow;
                for &kid in kids.iter().rev() {
                    self.follows.push(next);
                    next = self.first(kid, next);
                }
                for &kid in kids {
                    let follow = self.follows.pop().unwrap_or(follow);
                    self.emit(kid, follow);
                }
                debug_assert_eq!(self.follows.len(), base);
            }
            Node::Choice(kids) => self.choice(&pattern.kids[kids.range()], follow),
            Node::Repeat {
                body,
                min,
                max,
                greed,
            } => self.repeat(body, min, max, greed, follow),
            // Oniguruma calls such a group where it is defined, too, and that call counts.
            Node::Group { number, .. } if self.open_slot(number).is_some() => self.call(number),
            Node::Group { body, number } => self.group(body, number, follow),
            Node::Atomic { body } => {
                self.op(Op::Open);
                self.emit(body, ANYTHING);
                self.op(Op::CloseAtomic);
            }
            Node::Look { body, side } => self.look(body, side),
            Node::At(place) => {
                self.op(Op::At(place));
            }
            Node::Again { number, folded } => {
                let slot = number * 2;
                self.op(Op::Again { slot, folded });
            }
            Node::Call { number } => self.call(number),
        }
    }

    fn bytes(&mut self, text: Span) -> Span {
        Span::append(&mut self.programs.bytes, &self.pattern.bytes[text.range()])
    }

    /// Appends a call that `link_calls` completes.
    fn call(&mut self, number: u32) {
        let place = self.op(Op::Fail);
        self.calls.push((place, number));
    }

    fn choice(&mut self, branches: &[u32], follow: First) {
        let mut exits = Vec::new();
        if branches.len() < 4 {
            let mut rest = branches;
            while let [branch, others @ ..] = rest {
                rest = others;
                let Some(second) = others
                    .iter()
                    .map(|&other| self.first(other, follow))
                    .reduce(First::or)
                else {
                    self.emit(*branch, follow);
                    break;
                };
                let first = self.first(*branch, follow);
                let first_needs = self.programs.firsts.id(first);
                let second_needs = self.programs.firsts.id(second);
                let fork = self.op(Op::Fail);
                self.emit(*branch, follow);
                exits.push(self.op(Op::Fail));
                let op = Op::Fork {
                    first: fork + 1,
                    second: self.here(),
                    first_needs,
                    second_needs,
                };
                self.patch(fork, op);
            }
        } else {
            let firsts = branches.iter().map(|&branch| self.first(branch, follow));
            let firsts: Vec<First> = firsts.collect();
            let table = self.programs.table(&firsts);
            let ways = self.programs.ways.len();
            self.programs.ways.resize(ways + branches.len(), 0);
            self.op(Op::Branch {
                table,
                ways: ways as u32,
            });
            for (i, &branch) in branches.iter().enumerate() {
                if i > 0 {
                    exits.push(self.op(Op::Fail));
                }
                self.programs.ways[ways + i] = self.here();
                self.emit(branch, follow);
            }
        }

        let end = self.here();
        for exit in exits {
            self.patch(exit, Op::Jump(end));
        }
    }

    fn repeat(&mut self, body: u32, min: u32, max: u32, greed: Greed, follow: First) {
        if max == 0 {
            return;
        }
        if let Some(set) = self.pattern.single(&mut self.programs.sets, body)
            && min < u32::from(NO_LIMIT)
            && (max == FOREVER || max < u32::from(NO_LIMIT))
        {
            return self.repeat_one(
                set,
                min as u16,
                max.min(NO_LIMIT.into()) as u16,
                greed,
                follow,
            );
        }
        if greed == Greed::Possessive {
            self.op(Op::Open);
            self.repeat(body, min, max, Greed::Greedy, ANYTHING);
            self.op(Op::CloseAtomic);
            return;
        }
        let may_be_empty = self.facts(body).pass != ByteSet::NONE;
        let mut start = self.first(body, ANYTHING);
        let mut next = follow;
        // A loop in Oniguruma looks ahead if one of its two ways on starts with a fixed character.
        if greed == Greed::Greedy {
            if start.bytes.is_one_ascii() {
                start = start.seen_ahead();
            } else {
                next = next.seen_ahead();
            }
        }
        let inner = start.or(next);
        if max == FOREVER && min <= 1 {
            // `x*` is `x+` behind a choice to skip it.
            let skip = (min == 0).then(|| self.op(Op::Fail));
            let slot = self.slots;
            let top = self.here();
            if may_be_empty {
                self.slots += 1;
                self.op(Op::Stand { slot });
            }
            self.emit(body, inner);
            let check = may_be_empty.then(|| self.op(Op::Fail));
            let back = self.op(Op::Fail);
            let end = self.here();
            self.fork(back, top, end, start, next, greed);
            if let Some(at) = check {
                self.patch(at, Op::Stood { slot, exit: end });
            }
            if let Some(at) = skip {
                self.fork(at, at + 1, end, start, next, greed);
            }
            return;
        }
        let copies = if max == FOREVER { min } else { max };
        if max == 1 || u64::from(copies) * u64::from(self.size(body)) <= u64::from(UNROLL_LIMIT) {
            for _ in 0..min {
                self.emit(body, inner);
            }
            if max == FOREVER {
                return self.repeat(body, 0, max, greed, follow);
            }
            let mut skips = Vec::new();
            for _ in min..max {
                skips.push(self.op(Op::Fail));
                self.emit(body, inner);
            }
            let end = self.here();
            for at in skips {
                self.fork(at, at + 1, end, start, next, greed);
            }
            return;
        }
        let slot = self.slots;
        self.slots += 1;
        self.op(Op::Zero { slot });
        let count = self.op(Op::Fail);
        let fork = self.op(Op::Fail);
        let stand = self.slots;
        let top = self.here();
        if may_be_empty {
            self.slots += 1;
            self.op(Op::Stand { slot: stand });
        }
        self.emit(body, inner);
        let check = may_be_empty.then(|| self.op(Op::Fail));
        self.op(Op::Jump(count));
        let end = self.here();
        if let Some(at) = check {
            let slot = stand;
            self.patch(at, Op::Stood { slot, exit: end });
        }
        let body = top;
        self.patch(
            count,
            Op::Count {
                slot,
                min,
                max,
                body,
            },
        );
        self.fork(fork, top, end, start, next, greed);
    }

    fn repeat_one(&mut self, set: CharSet, min: u16, max: u16, greed: Greed, follow: First) {
        let bytes = set.bytes;
        let set = self.programs.sets.id(set);
        let op = if greed == Greed::Lazy {
            let follow = self.programs.firsts.id(follow);
            Op::Lazy {
                set,
                min,
                max,
                follow,
            }
        } else if greed == Greed::Possessive || !bytes.overlaps(follow.bytes) {
            // To give a character back helps only if the rest can start with one.
            Op::Run { set, min, max }
        } else {
            let follow = self.programs.firsts.id(follow.seen_ahead());
            Op::Greedy {
                set,
                min,
                max,
                follow,
            }
        };
        self.op(op);
    }

    /// Puts the choice between the body of a loop and the way out at `at`.
    fn fork(&mut self, at: u32, body: u32, end: u32, start: First, follow: First, greed: Greed) {
        let body = (body, self.programs.firsts.id(start));
        let end = (end, self.programs.firsts.id(follow));
        let (first, second) = if greed == Greed::Lazy {
            (end, body)
        } else {
            (body, end)
        };
        let op = Op::Fork {
            first: first.0,
            second: second.0,
            first_needs: first.1,
            second_needs: second.1,
        };
        self.patch(at, op);
    }

    /// The number of instructions for `node`, about, and exact enough up to [`UNROLL_LIMIT`].
    fn size(&self, node: u32) -> u32 {
        let size = match self.pattern.nodes[node as usize] {
            Node::Sequence(kids) | Node::Choice(kids) => {
                let kids = self.pattern.kids[kids.range()].iter();
                kids.fold(1, |total, &kid| {
                    if total > UNROLL_LIMIT {
                        total
                    } else {
                        total + self.size(kid)
                    }
                })
            }
            Node::Repeat { body, min, max, .. } => {
                let times = if max == FOREVER { min } else { max };
                1 + self.size(body) * times.clamp(1, UNROLL_LIMIT + 1)
            }
            Node::Group { body, .. } | Node::Atomic { body } | Node::Look { body, .. } => {
                2 + self.size(body)
            }
            _ => 1,
        };
        size.min(UNROLL_LIMIT + 1)
    }

    /// The smallest and largest number of characters that `node` takes.
    fn width(&self, node: u32) -> (u32, u32) {
        let kids = |kids: Span| {
            let kids = self.pattern.kids[kids.range()].iter();
            kids.map(|&kid| self.width(kid))
        };
        match self.pattern.nodes[node as usize] {
            Node::Text(text) => {
                let bytes = &self.pattern.bytes[text.range()];
                let chars = bytes.iter().filter(|&b| b & 0xc0 != 0x80).count() as u32;
                (chars, chars)
            }
            Node::One { .. } => (1, 1),
            Node::Sequence(parts) => kids(parts).fold((0, 0), |a, b| {
                // `FOREVER` stays the largest number.
                (a.0 + b.0, a.1.saturating_add(b.1))
            }),
            Node::Choice(branches) => kids(branches)
                .reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)))
                .unwrap_or_default(),
            Node::Repeat { body, min, max, .. } => {
                let width = self.width(body);
                (width.0.saturating_mul(min), width.1.saturating_mul(max))
            }
            Node::Group { body, .. } | Node::Atomic { body } => self.width(body),
            Node::Again { .. } | Node::Call { .. } => (0, FOREVER),
            Node::Empty | Node::Look { .. } | Node::At(_) => (0, 0),
        }
    }

    fn look(&mut self, body: u32, side: Side) {
        let pattern = self.pattern;
        let wanted = matches!(side, Side::Ahead | Side::Behind);
        let single = pattern.single(&mut self.programs.sets, body);
        let single = single.map(|set| self.programs.sets.id(set));
        if matches!(side, Side::Ahead | Side::NotAhead) {
            if let Some(set) = single {
                self.op(Op::AheadOne { set, wanted });
                return;
            }
            let open = self.op(Op::Open);
            self.emit(body, ANYTHING);
            if wanted {
                self.op(Op::CloseAhead);
            } else {
                self.op(Op::CloseNot);
                let next = self.here();
                self.patch(open, Op::OpenNot { next });
            }
            return;
        }
        let branches = match pattern.nodes[body as usize] {
            // `(?<!a|bc)` is `(?<!a)(?<!bc)`, and each part knows its own width.
            Node::Choice(kids) if !wanted => {
                for &kid in &pattern.kids[kids.range()] {
                    self.look(kid, side);
                }
                return;
            }
            _ if let Some(set) = single => {
                self.op(Op::BehindOne { set, wanted });
                return;
            }
            Node::Text(text) => {
                let bytes = self.bytes(text);
                self.op(Op::BehindBytes { bytes, wanted });
                return;
            }
            Node::Choice(kids) => &pattern.kids[kids.range()],
            _ => &[body],
        };
        if !wanted {
            let open = self.op(Op::Fail);
            self.behind(body);
            self.op(Op::CloseNot);
            let next = self.here();
            return self.patch(open, Op::OpenNot { next });
        }
        if let [body] = *branches {
            return self.behind(body);
        }
        // One choice of a branch is final, as for any look-around.
        self.op(Op::Open);
        let needs = self.programs.firsts.id(ANYTHING);
        let mut exits = Vec::new();
        for (i, &branch) in branches.iter().enumerate() {
            let fork = self.here();
            let is_last = i + 1 == branches.len();
            if !is_last {
                self.op(Op::Fail);
            }
            self.behind(branch);
            if !is_last {
                exits.push(self.op(Op::Fail));
                let op = Op::Fork {
                    first: fork + 1,
                    second: self.here(),
                    first_needs: needs,
                    second_needs: needs,
                };
                self.patch(fork, op);
            }
        }
        let end = self.here();
        for exit in exits {
            self.patch(exit, Op::Jump(end));
        }
        self.op(Op::CloseAtomic);
    }

    /// Code for `(?<=...)` around one `body`.
    fn behind(&mut self, body: u32) {
        let (min, max) = self.width(body);
        self.op(Op::OpenBehind { min, max });
        self.emit(body, ANYTHING);
        self.op(Op::CloseBehind);
    }
}

/// Copying a loop body this many instructions in all costs less than counting.
const UNROLL_LIMIT: u32 = 24;
