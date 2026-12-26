//! First-class Model Context Protocol support for KISS.
//!
//! A server is a child process that speaks one JSON-RPC message per line (`stdio`), or an HTTP
//! endpoint that answers each message with JSON or with a stream of events (`http`, `link`, `sse`).
//! `message`, `handshake` and `results` hold the protocol without input or output, `client` connects
//! callers with the task of a connection, and `manager` keeps one connection for each server.

// The tests start themselves and small tools again.
#![cfg_attr(test, allow(clippy::disallowed_methods))]

mod client;
pub mod config;
mod error;
mod handshake;
mod headers;
mod http;
mod link;
pub mod manager;
mod message;
pub mod oauth;
mod page_cache;
mod results;
mod sse;
mod stdio;
pub mod tool;

pub use config::{
    AuthMode, AuthSetting, ClientRegistration, ConfigPaths, ConfigScope, LoadedConfig, McpConfig,
    OAuthConfig, OAuthGrantType, ServerEntry,
};
pub use manager::{
    CachedPrompt, CachedResource, CachedTool, McpManager, ServerState, ServerStatus, ToolListing,
    probe_oauth_challenge,
};
pub use oauth::{
    PendingLogin, begin_login, finish_login, has_credentials, login_client_credentials, logout,
};
pub use results::{CallToolResult, ContentBlock, MediaContent, TextContent};
pub use tool::McpTool;
