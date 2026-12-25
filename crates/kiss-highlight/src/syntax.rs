//! The decoded syntax definitions: contexts, their patterns, and the scopes that these give.

use crate::data::{Data, Reader};
use crate::regexes::Regexes;
use crate::span::Span;
use crate::styles::Scope;

/// Stands for "none yet" where numbers are kept.
pub const NONE: u32 = u32::MAX;

/// Scopes that a context takes away from the text around it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Clear {
    Nothing,
    Top(u32),
    All,
}

/// A context names other contexts by a reference: the number of the syntax above [`REF_BITS`], and
/// the number of the context in that syntax below.
#[derive(Clone, Copy)]
pub struct Context {
    /// Scopes for the text of the context, with the matches that open and close it.
    pub meta: Span,
    /// Scopes for the text between these matches.
    pub content: Span,
    pub clear: Clear,
    pub prototype: Option<u32>,
    pub uses_backrefs: bool,
    pub items: Span,
    /// The scanning plan for this context when nothing else is involved, or [`NONE`].
    pub plan: u32,
}

const REF_BITS: u32 = 18;

/// What a match does to the stack of contexts. The spans are references in [`Syntaxes::numbers`].
#[derive(Clone, Copy)]
pub enum Operation {
    Stay,
    Pop,
    Push(Span),
    Set(Span),
}

#[derive(Clone, Copy)]
pub enum Item {
    /// All items of another context.
    Include(u32),
    Match(u32),
}

/// A pattern of a context, with what a match of it means.
#[derive(Clone, Copy)]
pub struct Rule {
    /// The pattern, in [`Syntaxes::regexes`].
    pub regex: u32,
    pub scopes: Span,
    /// For each group with scopes: its number, the number of scopes, the scopes.
    pub captures: Span,
    pub operation: Operation,
    pub with_prototype: Option<u32>,
    /// The pattern refers to groups of the match that opened the context.
    pub has_backrefs: bool,
}

/// The syntaxes in use. Each is decoded when something first refers to it.
pub struct Syntaxes {
    pub data: Data,
    /// The place of each syntax's first context in `contexts`, or [`NONE`].
    first_context: [u32; COUNT],
    /// The context that each decoded syntax starts in.
    start: [u32; COUNT],
    pub contexts: Vec<Context>,
    pub items: Vec<Item>,
    pub rules: Vec<Rule>,
    pub regexes: Regexes,
    /// Lists of scopes, captures and references, one after the other.
    pub numbers: Vec<u32>,
    pub scopes: Vec<Scope>,
}

/// The number of syntaxes. The records of the themes come after theirs.
pub const COUNT: usize = 228;

impl Syntaxes {
    pub fn new() -> Syntaxes {
        let (data, sets) = Data::load();
        Syntaxes {
            data,
            first_context: [NONE; COUNT],
            start: [NONE; COUNT],
            contexts: Vec::new(),
            items: Vec::new(),
            rules: Vec::new(),
            regexes: Regexes::new(sets),
            numbers: Vec::new(),
            scopes: Vec::new(),
        }
    }

    /// The first context of a syntax.
    pub fn start(&mut self, syntax: u32) -> u32 {
        self.context(syntax << REF_BITS);
        self.start[syntax as usize]
    }

    /// The place in `contexts` of a reference, or `None` if the definitions refer to a syntax that
    /// does not exist.
    pub fn context(&mut self, reference: u32) -> Option<u32> {
        let syntax = reference >> REF_BITS;
        if *self.first_context.get(syntax as usize)? == NONE {
            self.load(syntax);
        }
        self.loaded(reference)
    }

    /// As `context`, but `None` also for a syntax that is not decoded yet.
    fn loaded(&self, reference: u32) -> Option<u32> {
        let first = *self.first_context.get((reference >> REF_BITS) as usize)?;
        (first != NONE).then(|| first + (reference & ((1 << REF_BITS) - 1)))
    }

    /// Whether a context that `rule` enters may refer to the groups of its match. Contexts of
    /// syntaxes that are not decoded count, so that asking does not decode them.
    pub fn may_save_groups(&self, rule: &Rule) -> bool {
        let targets = match rule.operation {
            Operation::Push(targets) | Operation::Set(targets) => targets.range(),
            Operation::Stay | Operation::Pop => 0..0,
        };
        let mut references = self.numbers[targets].iter().chain(&rule.with_prototype);
        references.any(|&reference| match self.loaded(reference) {
            Some(context) => self.contexts[context as usize].uses_backrefs,
            None => true,
        })
    }

    fn load(&mut self, syntax: u32) {
        let record = self.data.record(syntax);
        let r = &mut Reader::new(&record);
        let first_context = self.contexts.len() as u32;
        self.first_context[syntax as usize] = first_context;
        self.start[syntax as usize] = first_context + r.number();
        let first_scope = self.scopes.len() as u32;
        self.scopes.extend(r.list(Scope::read));
        let mut first_regex = None;
        for len in r.list(Reader::number) {
            let regex = self.regexes.add(r.text(len));
            first_regex.get_or_insert(regex);
        }
        let first_regex = first_regex.unwrap_or_default();

        let reference = |r: &mut Reader| {
            let number = r.number();
            let syntax = if number & 1 == 1 { r.number() } else { syntax };
            syntax << REF_BITS | number >> 1
        };
        for _ in 0..r.number() {
            let flags = r.number();
            let clear = match flags >> 2 & 3 {
                0 => Clear::Nothing,
                1 => Clear::Top(r.number()),
                _ => Clear::All,
            };
            let meta = self.scope_list(r, first_scope);
            let content = self.scope_list(r, first_scope);
            let prototype = (flags & 2 != 0).then(|| reference(r));
            let first_item = self.items.len() as u32;
            for _ in 0..r.number() {
                let kind = r.number();
                if kind == 0 {
                    self.items.push(Item::Include(reference(r)));
                    continue;
                }
                let regex = first_regex + r.number();
                let scopes = self.scope_list(r, first_scope);
                let first_capture = self.numbers.len() as u32;
                if kind & 16 != 0 {
                    for _ in 0..r.number() {
                        self.numbers.push(r.number());
                        let count = self.numbers.len();
                        self.numbers.push(0);
                        self.numbers[count] = self.scope_list(r, first_scope).len;
                    }
                }
                let captures = Span::between(first_capture, self.numbers.len());
                let mut targets = || Span::append(&mut self.numbers, &r.list(reference));
                let operation = match kind >> 1 & 3 {
                    0 => Operation::Stay,
                    1 => Operation::Pop,
                    2 => Operation::Push(targets()),
                    _ => Operation::Set(targets()),
                };
                self.items.push(Item::Match(self.rules.len() as u32));
                self.rules.push(Rule {
                    regex,
                    scopes,
                    captures,
                    operation,
                    with_prototype: (kind & 32 != 0).then(|| reference(r)),
                    has_backrefs: kind & 8 != 0,
                });
            }
            self.contexts.push(Context {
                meta,
                content,
                clear,
                prototype,
                uses_backrefs: flags & 1 != 0,
                items: Span::between(first_item, self.items.len()),
                plan: NONE,
            });
        }
    }

    /// Reads a list of scopes of a syntax; `first` is the number of its first scope.
    fn scope_list(&mut self, r: &mut Reader, first: u32) -> Span {
        let from = self.numbers.len() as u32;
        for _ in 0..r.number() {
            self.numbers.push(first + r.number());
        }
        Span::between(from, self.numbers.len())
    }
}
