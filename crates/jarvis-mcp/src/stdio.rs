//! stdio transport: one JSON-RPC message per line on stdin/stdout; logs go to stderr.

use std::sync::Arc;

use serde_json::Value;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc;
use tokio::task::JoinSet;

use crate::protocol::{Server, ToolHost, parse_error};

/// Longest accepted line (a request with a task text is far smaller).
const MAX_LINE: usize = 1 << 20;

/// Serves newline-delimited JSON-RPC from `reader` to `writer` until `reader` ends.
/// Requests run concurrently (a waiting `run_task` does not block `stop`).
///
/// # Errors
/// Returns the I/O error that ended reading or writing.
pub async fn serve_lines<H, R, W>(
    server: Arc<Server<H>>,
    reader: R,
    mut writer: W,
) -> std::io::Result<()>
where
    H: ToolHost + 'static,
    R: AsyncBufRead + Unpin,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let (tx, mut rx) = mpsc::unbounded_channel::<Value>();
    let writer_task = tokio::spawn(async move {
        while let Some(message) = rx.recv().await {
            // serde_json never emits raw newlines, so one message stays on one line.
            let mut line = message.to_string();
            line.push('\n');
            writer.write_all(line.as_bytes()).await?;
            writer.flush().await?;
        }
        Ok::<(), std::io::Error>(())
    });

    let mut requests = JoinSet::new();
    let mut lines = reader.lines();
    let read_result = loop {
        let line = match lines.next_line().await {
            Ok(Some(line)) => line,
            Ok(None) => break Ok(()),
            Err(err) => break Err(err),
        };
        if line.trim().is_empty() {
            continue;
        }
        if line.len() > MAX_LINE {
            let _ = tx.send(parse_error("message too large"));
            continue;
        }
        match serde_json::from_str::<Value>(&line) {
            Ok(message) => {
                let server = Arc::clone(&server);
                let tx = tx.clone();
                requests.spawn(async move {
                    if let Some(reply) = server.handle(message).await {
                        let _ = tx.send(reply);
                    }
                });
            }
            Err(err) => {
                let _ = tx.send(parse_error(&err.to_string()));
            }
        }
        while requests.try_join_next().is_some() {}
    };
    while requests.join_next().await.is_some() {}
    drop(tx);
    let write_result = writer_task
        .await
        .unwrap_or_else(|err| Err(std::io::Error::other(err)));
    read_result.and(write_result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::ToolResult;
    use crate::tools::ToolCall;
    use async_trait::async_trait;
    use tokio::io::BufReader;

    struct Host;

    #[async_trait]
    impl ToolHost for Host {
        async fn call(&self, _call: ToolCall, _client: &str) -> ToolResult {
            ToolResult::text("ok")
        }
    }

    #[tokio::test]
    async fn answers_each_line_and_reports_parse_errors() {
        let input = b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n\n\
                      not json\n\
                      {\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n\
                      {\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":{\"name\":\"stop\"}}\n";
        let (client, server_side) = tokio::io::duplex(1 << 16);
        let server = Arc::new(Server::new(Host, "jarvis", "0"));
        serve_lines(server, BufReader::new(&input[..]), server_side)
            .await
            .expect("served");
        let mut output = String::new();
        let mut client = BufReader::new(client);
        while let Ok(n) = tokio::io::AsyncBufReadExt::read_line(&mut client, &mut output).await {
            if n == 0 || output.lines().count() == 3 {
                break;
            }
        }
        let replies: Vec<Value> = output
            .lines()
            .map(|line| serde_json::from_str(line).expect("one JSON message per line"))
            .collect();
        assert_eq!(replies.len(), 3, "{output}");
        assert!(
            replies
                .iter()
                .any(|r| r["id"] == 1 && r["result"].is_object())
        );
        assert!(replies.iter().any(|r| r["error"]["code"] == -32700));
        assert!(
            replies
                .iter()
                .any(|r| r["id"] == 2 && r["result"]["content"][0]["text"] == "ok")
        );
    }
}
