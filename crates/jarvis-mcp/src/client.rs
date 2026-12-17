//! MCP client (T5.7, FR-64): talks to a user-configured stdio MCP server so the planner can
//! call its tools instead of driving the GUI.
//!
//! Handshake: `initialize` (2025-11-25) + `notifications/initialized`; a server that only
//! speaks the stateless 2026-07-28 revision answers `initialize` with "method not found",
//! and the client then sends the version in every request's `_meta` instead.

use std::collections::HashMap;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{Mutex, oneshot};

use crate::protocol::LATEST_PROTOCOL;

const HANDSHAKE_PROTOCOL: &str = "2025-11-25";
const INIT_TIMEOUT: Duration = Duration::from_secs(20);
/// Longest tool call.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_PAGES: usize = 20;

type Pending = Arc<std::sync::Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>>;
type Writer = Arc<Mutex<Box<dyn AsyncWrite + Unpin + Send>>>;

/// A tool offered by a server.
#[derive(Debug, Clone, PartialEq)]
pub struct RemoteTool {
    /// Tool name.
    pub name: String,
    /// Description (server-provided, untrusted text).
    pub description: String,
    /// JSON Schema of the arguments.
    pub input_schema: Value,
}

/// A connected MCP server.
pub struct McpClient {
    name: String,
    writer: Writer,
    pending: Pending,
    next_id: AtomicU64,
    stateless: bool,
    tools: Vec<RemoteTool>,
    /// The server process (killed when the client is dropped).
    child: Option<tokio::process::Child>,
}

impl std::fmt::Debug for McpClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpClient")
            .field("name", &self.name)
            .field("tools", &self.tools.len())
            .finish_non_exhaustive()
    }
}

impl McpClient {
    /// Starts `command args…` and connects to it over stdio.
    ///
    /// # Errors
    /// A readable reason when the process cannot start or the handshake fails.
    pub async fn spawn(name: &str, command: &str, args: &[String]) -> Result<Self, String> {
        let mut child = tokio::process::Command::new(command)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|err| format!("cannot start `{command}`: {err}"))?;
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            return Err("the server's stdio is not available".to_owned());
        };
        if let Some(stderr) = child.stderr.take() {
            let server = name.to_owned();
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    tracing::debug!(server, "mcp server: {line}");
                }
            });
        }
        let mut client = Self::connect(name, BufReader::new(stdout), stdin).await?;
        client.child = Some(child);
        Ok(client)
    }

    /// Connects over an existing reader/writer pair (tests, other transports).
    ///
    /// # Errors
    /// A readable reason when the handshake or the tool listing fails.
    pub async fn connect<R, W>(name: &str, reader: R, writer: W) -> Result<Self, String>
    where
        R: AsyncBufRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let writer: Writer = Arc::new(Mutex::new(Box::new(writer)));
        let pending: Pending = Arc::default();
        spawn_reader(reader, Arc::clone(&writer), Arc::clone(&pending));
        let mut client = Self {
            name: name.to_owned(),
            writer,
            pending,
            next_id: AtomicU64::new(1),
            stateless: false,
            tools: Vec::new(),
            child: None,
        };
        let init = client
            .request(
                "initialize",
                json!({
                    "protocolVersion": HANDSHAKE_PROTOCOL,
                    "capabilities": {},
                    "clientInfo": { "name": "jarvis", "version": env!("CARGO_PKG_VERSION") }
                }),
                INIT_TIMEOUT,
            )
            .await;
        match init {
            Ok(_) => client.notify("notifications/initialized").await?,
            Err(err) if err.contains("(-32601)") => client.stateless = true,
            Err(err) => return Err(format!("handshake failed: {err}")),
        }
        client.tools = client.list_tools().await?;
        Ok(client)
    }

    /// The server's name from the configuration.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The tools the server offers.
    #[must_use]
    pub fn tools(&self) -> &[RemoteTool] {
        &self.tools
    }

    /// Calls `tool` with `arguments` (a JSON object); the result text, or the error text.
    ///
    /// # Errors
    /// The tool's error result, a protocol error or a timeout, as text.
    pub async fn call(&self, tool: &str, arguments: Value) -> Result<String, String> {
        if !self.tools.iter().any(|t| t.name == tool) {
            return Err(format!("`{}` has no tool `{tool}`", self.name));
        }
        if !arguments.is_object() {
            return Err("the arguments must be a JSON object".to_owned());
        }
        let result = self
            .request(
                "tools/call",
                json!({ "name": tool, "arguments": arguments }),
                CALL_TIMEOUT,
            )
            .await?;
        let text = result_text(&result);
        if result.get("isError").and_then(Value::as_bool) == Some(true) {
            Err(if text.is_empty() {
                "the tool reported an error".to_owned()
            } else {
                text
            })
        } else {
            Ok(text)
        }
    }

    async fn list_tools(&self) -> Result<Vec<RemoteTool>, String> {
        let mut tools = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let params = match &cursor {
                Some(cursor) => json!({ "cursor": cursor }),
                None => json!({}),
            };
            let page = self.request("tools/list", params, INIT_TIMEOUT).await?;
            for tool in page
                .get("tools")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let Some(name) = tool.get("name").and_then(Value::as_str) else {
                    continue;
                };
                tools.push(RemoteTool {
                    name: name.to_owned(),
                    description: tool
                        .get("description")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    input_schema: tool
                        .get("inputSchema")
                        .cloned()
                        .unwrap_or_else(|| json!({ "type": "object" })),
                });
            }
            cursor = page
                .get("nextCursor")
                .and_then(Value::as_str)
                .map(str::to_owned);
            if cursor.is_none() {
                break;
            }
        }
        Ok(tools)
    }

    async fn request(
        &self,
        method: &str,
        mut params: Value,
        timeout: Duration,
    ) -> Result<Value, String> {
        if self.stateless {
            if let Value::Object(map) = &mut params {
                map.insert(
                    "_meta".to_owned(),
                    json!({
                        "io.modelcontextprotocol/protocolVersion": LATEST_PROTOCOL,
                        "io.modelcontextprotocol/clientInfo": { "name": "jarvis", "version": env!("CARGO_PKG_VERSION") },
                        "io.modelcontextprotocol/clientCapabilities": {}
                    }),
                );
            }
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        lock(&self.pending).insert(id, tx);
        let message = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        if let Err(err) = write_line(&self.writer, &message).await {
            lock(&self.pending).remove(&id);
            return Err(err);
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(format!("`{}` closed the connection", self.name)),
            Err(_) => {
                lock(&self.pending).remove(&id);
                let _ = write_line(
                    &self.writer,
                    &json!({ "jsonrpc": "2.0", "method": "notifications/cancelled",
                             "params": { "requestId": id, "reason": "timeout" } }),
                )
                .await;
                Err(format!(
                    "`{method}` timed out after {} s",
                    timeout.as_secs()
                ))
            }
        }
    }

    async fn notify(&self, method: &str) -> Result<(), String> {
        write_line(&self.writer, &json!({ "jsonrpc": "2.0", "method": method })).await
    }
}

fn lock<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

async fn write_line(writer: &Writer, message: &Value) -> Result<(), String> {
    let mut line = message.to_string();
    line.push('\n');
    let mut writer = writer.lock().await;
    writer
        .write_all(line.as_bytes())
        .await
        .map_err(|err| format!("cannot write to the server: {err}"))?;
    writer
        .flush()
        .await
        .map_err(|err| format!("cannot write to the server: {err}"))
}

fn spawn_reader<R>(reader: R, writer: Writer, pending: Pending)
where
    R: AsyncBufRead + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        let mut lines = reader.lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let Ok(message) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            let id = message.get("id").cloned();
            if message.get("method").is_some() {
                // A request from the server (sampling, roots, elicitation): not offered.
                if let Some(id) = id {
                    let reply = json!({ "jsonrpc": "2.0", "id": id,
                        "error": { "code": -32601, "message": "Jarvis does not offer this to servers" } });
                    let _ = write_line(&writer, &reply).await;
                }
                continue;
            }
            let Some(id) = id.and_then(|id| id.as_u64()) else {
                continue;
            };
            let Some(tx) = lock(&pending).remove(&id) else {
                continue;
            };
            let result = match (message.get("result"), message.get("error")) {
                (Some(result), _) => Ok(result.clone()),
                (None, Some(error)) => Err(format!(
                    "{} ({})",
                    error
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("error"),
                    error.get("code").and_then(Value::as_i64).unwrap_or(0)
                )),
                (None, None) => Err("an empty response".to_owned()),
            };
            let _ = tx.send(result);
        }
        // The server is gone: fail every waiting request.
        lock(&pending).clear();
    });
}

/// Text of a `tools/call` result: text parts, else structured content.
fn result_text(result: &Value) -> String {
    let mut parts = Vec::new();
    for part in result
        .get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        match part.get("type").and_then(Value::as_str) {
            Some("text") => {
                if let Some(text) = part.get("text").and_then(Value::as_str) {
                    parts.push(text.to_owned());
                }
            }
            Some("resource") => {
                if let Some(text) = part.pointer("/resource/text").and_then(Value::as_str) {
                    parts.push(text.to_owned());
                }
            }
            Some(other) => parts.push(format!("[{other} content]")),
            None => {}
        }
    }
    if parts.is_empty() {
        if let Some(structured) = result.get("structuredContent") {
            return structured.to_string();
        }
    }
    parts.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{Server, ToolHost, ToolResult};
    use crate::tools::ToolCall;
    use async_trait::async_trait;

    struct Host;

    #[async_trait]
    impl ToolHost for Host {
        async fn call(&self, call: ToolCall, _client: &str) -> ToolResult {
            match call {
                ToolCall::Stop => ToolResult::error("nothing is running"),
                other => ToolResult::text(format!("{other:?}")),
            }
        }
    }

    /// Our own MCP server on one end of a pipe, the client on the other.
    async fn connected() -> McpClient {
        let (client_side, server_side) = tokio::io::duplex(1 << 16);
        let (server_read, server_write) = tokio::io::split(server_side);
        let server = Arc::new(Server::new(Host, "jarvis", "0"));
        tokio::spawn(crate::serve_lines(
            server,
            BufReader::new(server_read),
            server_write,
        ));
        let (client_read, client_write) = tokio::io::split(client_side);
        McpClient::connect("desk", BufReader::new(client_read), client_write)
            .await
            .expect("connect")
    }

    #[tokio::test]
    async fn lists_and_calls_tools_of_a_real_server() {
        let client = connected().await;
        let names: Vec<_> = client.tools().iter().map(|t| t.name.as_str()).collect();
        assert!(
            names.contains(&"observe") && names.contains(&"act"),
            "{names:?}"
        );
        assert_eq!(
            client.call("act", json!({"line": "invoke e4"})).await,
            Ok("Act { line: \"invoke e4\", hwnd: None }".to_owned())
        );
        assert_eq!(
            client.call("stop", json!({})).await,
            Err("nothing is running".to_owned())
        );
        assert!(client.call("format_disk", json!({})).await.is_err());
        assert!(client.call("act", json!("x")).await.is_err());
        let invalid = client.call("act", json!({})).await;
        assert!(invalid.is_err_and(|e| e.contains("required")));
    }

    #[test]
    fn result_text_prefers_text_parts() {
        assert_eq!(
            result_text(
                &json!({"content": [{"type": "text", "text": "a"}, {"type": "image", "data": "x"}]})
            ),
            "a\n[image content]"
        );
        assert_eq!(
            result_text(&json!({"content": [], "structuredContent": {"n": 1}})),
            "{\"n\":1}"
        );
    }
}
