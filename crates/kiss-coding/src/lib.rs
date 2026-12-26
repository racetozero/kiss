//! kiss-coding harness: sessions, compaction, settings,
//! project context, skills, prompt templates, search tools, and the
//! AgentSession facade.

// The tests start themselves and small tools again.
#![cfg_attr(test, allow(clippy::disallowed_methods))]

mod account_failover;
pub mod advisor;
mod autoresearch;
mod child_turn;
pub mod compaction;
mod context_file;
pub mod context_files;
pub mod decision;
pub mod export;
mod frontmatter;
pub mod iterative;
pub mod model_choice;
pub mod prompts;
pub mod session;
pub mod session_runner;
pub mod settings;
pub mod skills;
pub mod subagents;
pub mod system_prompt;
pub mod tools;
pub mod trust;
pub mod workflows;

pub use session::entry::{SessionEntry, SessionHeader};
pub use session::manager::{
    EntryInfo, EntryKind, MessageRole, SessionListing, SessionManager, default_session_dir,
    session_dir,
};
pub use session_runner::{
    AgentSession, EphemeralResponse, PromptMode, QueueKind, RunPhase, SessionEvent,
    SessionEventSink, TreeNavigationOutcome, WorkflowTurnStatus,
};
pub use settings::Settings;
