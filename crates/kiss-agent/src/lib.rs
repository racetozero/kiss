//! kiss-agent runtime: turn loop, events, tool contract, and
//! the four harness-core tools (read, bash, edit, write).

// The tests start themselves and small tools again.
#![cfg_attr(test, allow(clippy::disallowed_methods))]

pub mod agent_loop;
pub mod config;
pub mod event_json;
pub mod events;
pub mod message;
pub mod tool;
#[cfg(feature = "native-tools")]
pub mod tools;
pub mod validate;

pub use agent_loop::{EventSink, run_agent_loop, run_agent_loop_continue};
pub use config::{
    AgentContext, AgentLoopConfig, BeforeToolCallResult, StreamFn, TurnInfo, TurnUpdate,
};
pub use events::AgentEvent;
pub use message::{
    AgentMessage, BashExecutionMessage, BranchSummaryMessage, CompactionSummaryMessage,
    CustomMessage, convert_to_llm,
};
pub use tool::{AgentTool, DynTool, ExecutionMode, ToolResult, ToolUpdateSink};
