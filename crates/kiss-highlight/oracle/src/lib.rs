//! The syntax definitions of `two-face`, decoded into plain structures, and code to try them on.
//!
//! `SyntaxSet` keeps the contexts of each syntax as private, zlib-compressed bincode. Its JSON form
//! exposes those bytes, and the structures here repeat syntect 5.3.0's field order to read them.

use serde::Deserialize;
use std::collections::BTreeMap;
use std::io::Read;

pub mod samples;

#[derive(Debug, Deserialize)]
pub struct Set {
    pub syntaxes: Vec<Syntax>,
}

#[derive(Debug, Deserialize)]
pub struct Syntax {
    pub name: String,
    pub file_extensions: Vec<String>,
    pub scope: String,
    pub hidden: bool,
    pub serialized_lazy_contexts: Vec<u8>,
}

#[derive(Debug, Deserialize)]
pub struct Contexts {
    pub context_ids: BTreeMap<String, ContextId>,
    pub contexts: Vec<Context>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
pub struct ContextId {
    pub syntax: usize,
    pub context: usize,
}

#[derive(Debug, Deserialize)]
pub enum ClearAmount {
    TopN(usize),
    All,
}

#[derive(Debug, Deserialize)]
pub struct Context {
    pub meta_scope: Vec<String>,
    pub meta_content_scope: Vec<String>,
    pub meta_include_prototype: bool,
    pub clear_scopes: Option<ClearAmount>,
    pub prototype: Option<ContextId>,
    pub uses_backrefs: bool,
    pub patterns: Vec<Pattern>,
}

#[derive(Debug, Deserialize)]
pub enum Pattern {
    Match(MatchPattern),
    Include(Reference),
}

#[derive(Debug, Deserialize)]
pub struct MatchPattern {
    pub has_captures: bool,
    pub regex: String,
    pub scope: Vec<String>,
    pub captures: Option<Vec<(usize, Vec<String>)>>,
    pub operation: Operation,
    pub with_prototype: Option<Reference>,
}

#[derive(Debug, Deserialize)]
pub enum Reference {
    Named(String),
    ByScope {
        scope: String,
        sub_context: Option<String>,
        with_escape: bool,
    },
    File {
        name: String,
        sub_context: Option<String>,
        with_escape: bool,
    },
    Inline(String),
    Direct(ContextId),
}

#[derive(Debug, Deserialize)]
pub enum Operation {
    Push(Vec<Reference>),
    Set(Vec<Reference>),
    Pop,
    None,
}

impl Syntax {
    pub fn contexts(&self) -> Contexts {
        let mut raw = Vec::new();
        flate2::read::ZlibDecoder::new(&self.serialized_lazy_contexts[..])
            .read_to_end(&mut raw)
            .expect("the contexts of a syntax are a zlib stream");
        bincode::deserialize(&raw).expect("the structures here repeat syntect's field order")
    }
}

pub fn load() -> Set {
    let json = serde_json::to_vec(&two_face::syntax::extra_newlines()).expect("a set serializes");
    serde_json::from_slice(&json).expect("the JSON form of a set has these fields")
}
