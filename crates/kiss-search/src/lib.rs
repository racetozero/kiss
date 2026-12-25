//! Finds files the way ripgrep does: with git's ignore rules, without hidden files, and in a fixed
//! order.
//!
//! The rules, the glob dialect and the error texts are those of the crates `ignore` 0.4 and
//! `globset` 0.4. What differs is the work: a glob is a bit set instead of a regular expression, the
//! usual lines of an ignore file need one lookup, and [`Walk`] gives files while it still reads
//! directories, so a search that has enough stops early and never holds the whole tree.

#![forbid(unsafe_code)]

mod everything;
mod glob;
mod parallel;
mod rules;
mod walk;

pub use everything::list_everything;
pub use glob::{Glob, GlobError, GlobOptions};
pub use parallel::in_parallel;
pub use rules::{GlobalRules, Rules, Verdict};
pub use walk::{FileFilter, Files, Order, Walk};
