//! The patterns of the syntaxes in use, each compiled when something first tries to match it.
//!
//! A context can have hundreds of patterns, and a line of code tries few of them. Before that, only
//! their outline is needed: what the first character of a match can be.

use crate::charset::{Sets, byte_at, byte_before, width};
use crate::matcher::{Matcher, Tried};
use crate::pattern::Outline;
use crate::program::{Program, Programs};
use crate::span::Span;

/// Stands for "none yet".
const NONE: u32 = u32::MAX;
/// Stands for a pattern that cannot be compiled, and so never matches.
const BROKEN: u32 = NONE - 1;

struct Regex {
    /// Its place in [`Regexes::texts`].
    text: Span,
    /// The match must tell the places of its groups.
    keep_groups: bool,
    /// Its place in [`Regexes::outlines`], or [`NONE`].
    outline: u32,
    /// Its place in [`Regexes::compiled`], [`NONE`] or [`BROKEN`].
    program: u32,
}

pub struct Regexes {
    all: Vec<Regex>,
    texts: String,
    outlines: Vec<Outline>,
    compiled: Vec<Program>,
    programs: Programs,
    pub matcher: Matcher,
}

impl Regexes {
    pub fn new(sets: Sets) -> Regexes {
        Regexes {
            all: Vec::new(),
            texts: String::new(),
            outlines: Vec::new(),
            compiled: Vec::new(),
            programs: Programs::new(sets),
            matcher: Matcher::default(),
        }
    }

    /// Adds a pattern and returns its number, which is one higher for each call.
    pub fn add(&mut self, text: &str) -> u32 {
        let from = self.texts.len() as u32;
        self.texts.push_str(text);
        self.all.push(Regex {
            text: Span::between(from, self.texts.len()),
            keep_groups: false,
            outline: NONE,
            program: NONE,
        });
        self.all.len() as u32 - 1
    }

    pub fn text(&self, regex: u32) -> &str {
        &self.texts[self.all[regex as usize].text.range()]
    }

    /// Whether the last match of a pattern told the places of all its groups.
    pub fn keeps_groups(&self, regex: u32) -> bool {
        let program = self.all[regex as usize].program;
        let program = self.compiled.get(program as usize);
        program.is_some_and(|program| program.keeps_groups || program.groups == 1)
    }

    /// Asks for the groups of the later matches.
    pub fn keep_groups(&mut self, regex: u32) {
        let regex = &mut self.all[regex as usize];
        let known = self.compiled.get(regex.program as usize);
        if known.is_some_and(|program| !program.keeps_groups) {
            regex.program = NONE;
        }
        regex.keep_groups = true;
    }

    pub fn outline(&mut self, regex: u32) -> &Outline {
        let regex = &mut self.all[regex as usize];
        if regex.outline == NONE {
            regex.outline = self.outlines.len() as u32;
            let text = &self.texts[regex.text.range()];
            self.outlines.push(self.programs.outline(text));
        }
        &self.outlines[regex.outline as usize]
    }

    /// Compiles the pattern if that has not happened, and returns its place in `compiled`.
    #[inline]
    pub fn compile(&mut self, regex: u32) -> Option<usize> {
        let regex = &mut self.all[regex as usize];
        if regex.program == NONE {
            let text = &self.texts[regex.text.range()];
            regex.program = match self.programs.compile(text, regex.keep_groups) {
                Ok(program) => {
                    self.compiled.push(program);
                    self.compiled.len() as u32 - 1
                }
                Err(_) => BROKEN,
            };
        }
        (regex.program != BROKEN).then_some(regex.program as usize)
    }

    /// Tries a match at `at` for a search that began at `from`. Its groups are then in `matcher`.
    #[inline]
    pub fn try_at(&mut self, regex: u32, text: &str, from: usize, at: usize) -> Tried {
        match self.compile(regex) {
            Some(program) => {
                let program = &self.compiled[program];
                self.matcher.try_at(&self.programs, program, text, from, at)
            }
            None => Tried::Fails,
        }
    }

    /// Finds the first match at or after `from`.
    pub fn search(&mut self, regex: u32, text: &str, from: usize) -> bool {
        let outline = *self.outline(regex);
        let mut at = from;
        while at <= text.len() {
            if outline.admits(byte_before(text, at), byte_at(text, at)) {
                match self.try_at(regex, text, from, at) {
                    Tried::Matches => return true,
                    Tried::GaveUp => return false,
                    Tried::Fails => {}
                }
            }
            at += width(byte_at(text, at));
        }
        false
    }
}
