//! MCP server (Phase 5, FR-63): JSON-RPC protocol core, Skynet's six tools, and the stdio and
//! localhost HTTP transports. The host that actually observes and acts lives in the CLI
//! (`skynet mcp`); every action it runs goes through the safety gate like any other source.
//! No Win32.

#![warn(clippy::pedantic)]

mod b64;
mod client;
mod http;
mod protocol;
mod stdio;
mod tools;

pub use client::{CALL_TIMEOUT, McpClient, RemoteTool};
pub use http::{HttpError, HttpOptions, MIN_TOKEN_LEN, serve_http};
pub use protocol::{
    Content, ERROR_UNSUPPORTED_VERSION, LATEST_PROTOCOL, SUPPORTED_PROTOCOLS, Server, ToolHost,
    ToolResult,
};
pub use stdio::serve_lines;
pub use tools::{ToolCall, ToolCallError, tool_definitions};
