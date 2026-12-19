//! Real OS pipes, no desktop access, credentials or external server installation.
use std::{sync::Arc, time::Duration};

use async_trait::async_trait;
use serde_json::{Value, json};
use skynet_mcp::{LATEST_PROTOCOL, McpClient, Server, ToolCall, ToolHost, ToolResult, serve_lines};
use tokio::{io::BufReader, sync::Notify};

#[tokio::main(flavor = "current_thread")]
async fn main() {
    match std::env::args().nth(1).as_deref() {
        Some("--desk-child") => {
            let server = Arc::new(Server::new(Desk::default(), "desk", "1"));
            serve_lines(
                server,
                BufReader::new(tokio::io::stdin()),
                tokio::io::stdout(),
            )
            .await
            .unwrap();
        }
        Some("--files-child") => files_server(),
        _ => tokio::time::timeout(Duration::from_secs(20), async {
            stop_interrupts_pending_call().await;
            stateless_files_server().await;
        })
        .await
        .expect("stdio subprocess stalled"),
    }
}

async fn spawn(arg: &str) -> McpClient {
    let executable = std::env::current_exe().unwrap();
    McpClient::spawn("test", executable.to_str().unwrap(), &[arg.to_owned()])
        .await
        .unwrap()
}

#[derive(Default)]
struct Desk {
    started: Notify,
    stopped: Notify,
}

#[async_trait]
impl ToolHost for Desk {
    async fn call(&self, call: ToolCall, _: &str) -> ToolResult {
        match call {
            ToolCall::RunTask { .. } => {
                self.started.notify_one();
                self.stopped.notified().await;
                ToolResult::text("stopped")
            }
            ToolCall::Stop => {
                self.started.notified().await;
                self.stopped.notify_one();
                ToolResult::text("stopping")
            }
            _ => ToolResult::error("unexpected tool"),
        }
    }
}

async fn stop_interrupts_pending_call() {
    let client = spawn("--desk-child").await;
    assert_eq!(client.tools().len(), 6);
    let (task, stop) = tokio::join!(
        client.call("run_task", json!({"task":"wait","wait_s":30})),
        client.call("stop", json!({})),
    );
    assert_eq!(stop.unwrap(), "stopping");
    assert_eq!(task.unwrap(), "stopped");
}

async fn stateless_files_server() {
    let client = spawn("--files-child").await;
    assert_eq!(client.tools().len(), 2);
    let result = client.call("read", json!({"path":"notes.txt"})).await;
    assert_eq!(result.unwrap(), "bir\niki");
    let missing = client.call("read", json!({"path":"missing"})).await;
    assert_eq!(missing.unwrap_err(), "missing file");
}

// Independent wire implementation with a two-page catalog and a virtual file.
fn files_server() {
    for line in std::io::stdin().lines() {
        let request: Value = serde_json::from_str(&line.unwrap()).unwrap();
        let id = &request["id"];
        if request["method"] == "initialize" {
            println!(
                "{}",
                json!({"jsonrpc":"2.0","id":id,
                "error":{"code":-32601,"message":"method not found"}})
            );
            continue;
        }
        let params = &request["params"];
        assert_eq!(
            params["_meta"]["io.modelcontextprotocol/protocolVersion"],
            LATEST_PROTOCOL
        );
        let result = match request["method"].as_str().unwrap() {
            "tools/list" if params["cursor"].is_null() => json!({
                "tools":[{"name":"list","inputSchema":{"type":"object"}}],"nextCursor":"more"
            }),
            "tools/list" => {
                assert_eq!(params["cursor"], "more");
                json!({"tools":[{"name":"read","inputSchema":{"type":"object"}}]})
            }
            "tools/call" => {
                assert_eq!(params["name"], "read");
                if params["arguments"]["path"] == "notes.txt" {
                    json!({"content":[{"type":"resource","resource":{
                        "uri":"file:///notes.txt","text":"bir\niki"}}]})
                } else {
                    json!({"isError":true,"content":[{"type":"text","text":"missing file"}]})
                }
            }
            method => panic!("unexpected method {method}"),
        };
        println!("{}", json!({"jsonrpc":"2.0","id":id,"result":result}));
    }
}
