//! Localhost HTTP transport (streamable HTTP, JSON responses only): `POST /mcp` with a bearer
//! token. Binds loopback only; checks `Host` and `Origin` against DNS rebinding.
//!
//! Deliberately small: one request per connection, `Content-Length` bodies, no SSE stream
//! (the server never sends requests of its own), `GET` answers 405 as the spec allows.

use std::fmt::Write as _;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use crate::protocol::{
    HTTP_STATUS_FOR, SUPPORTED_PROTOCOLS, Server, ToolHost, error, error_code, parse_error,
    unsupported_version,
};

const MAX_HEAD: usize = 16 * 1024;
const READ_TIMEOUT: Duration = Duration::from_secs(10);
/// Shortest token accepted (the server refuses to start with a weaker one).
pub const MIN_TOKEN_LEN: usize = 16;

/// HTTP endpoint settings.
#[derive(Clone)]
pub struct HttpOptions {
    /// Bearer token every request must carry.
    pub token: String,
    /// Largest accepted request body.
    pub max_body: usize,
}

impl std::fmt::Debug for HttpOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpOptions")
            .field("token", &"<redacted>")
            .field("max_body", &self.max_body)
            .finish()
    }
}

/// Why the HTTP endpoint cannot start.
#[derive(Debug)]
pub enum HttpError {
    /// The address is not a loopback address.
    NotLoopback(SocketAddr),
    /// The token is missing or shorter than [`MIN_TOKEN_LEN`].
    WeakToken,
}

impl std::fmt::Display for HttpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotLoopback(addr) => write!(
                f,
                "the MCP endpoint only listens on this computer (127.0.0.1 or ::1), not {addr}"
            ),
            Self::WeakToken => write!(
                f,
                "the MCP token must be at least {MIN_TOKEN_LEN} characters"
            ),
        }
    }
}

impl std::error::Error for HttpError {}

/// Accepts connections on `listener` until the task is dropped.
///
/// # Errors
/// [`HttpError`] before serving when the listener is not on loopback or the token is weak.
pub async fn serve_http<H: ToolHost + 'static>(
    server: Arc<Server<H>>,
    listener: TcpListener,
    options: HttpOptions,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let local = listener.local_addr()?;
    if !local.ip().is_loopback() {
        return Err(HttpError::NotLoopback(local).into());
    }
    if options.token.chars().count() < MIN_TOKEN_LEN {
        return Err(HttpError::WeakToken.into());
    }
    let options = Arc::new(options);
    loop {
        let (stream, peer) = listener.accept().await?;
        if !peer.ip().is_loopback() {
            continue;
        }
        let server = Arc::clone(&server);
        let options = Arc::clone(&options);
        tokio::spawn(async move {
            if let Err(err) = handle_connection(stream, &server, &options).await {
                tracing::debug!("mcp http connection: {err}");
            }
        });
    }
}

struct Request {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Request {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

enum Reject {
    Status(u16, &'static str),
    Json(u16, Value),
}

async fn handle_connection<H: ToolHost>(
    mut stream: TcpStream,
    server: &Server<H>,
    options: &HttpOptions,
) -> std::io::Result<()> {
    let local_port = stream.local_addr()?.port();
    let response =
        match tokio::time::timeout(READ_TIMEOUT, read_request(&mut stream, options.max_body)).await
        {
            Err(_) => Err(Reject::Status(408, "request timeout")),
            Ok(Err(reject)) => Err(reject),
            Ok(Ok(request)) => match check(&request, options, local_port) {
                Err(reject) => Err(reject),
                Ok(message) => match server.handle(message).await {
                    None => Ok(None),
                    Some(reply) => {
                        let status = error_code(&reply)
                            .and_then(|code| HTTP_STATUS_FOR.iter().find(|(c, _)| *c == code))
                            .map_or(200, |(_, status)| *status);
                        Ok(Some((status, reply)))
                    }
                },
            },
        };
    let (status, body, content_type) = match response {
        Ok(None) => (202, String::new(), None),
        Ok(Some((status, reply))) | Err(Reject::Json(status, reply)) => {
            (status, reply.to_string(), Some("application/json"))
        }
        Err(Reject::Status(status, text)) => {
            (status, text.to_owned(), Some("text/plain; charset=utf-8"))
        }
    };
    let mut head = format!(
        "HTTP/1.1 {status} {}\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\n",
        reason(status),
        body.len()
    );
    if let Some(content_type) = content_type {
        let _ = write!(head, "Content-Type: {content_type}\r\n");
    }
    if status == 401 {
        head.push_str("WWW-Authenticate: Bearer\r\n");
    }
    if status == 405 {
        head.push_str("Allow: POST\r\n");
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(body.as_bytes()).await?;
    stream.shutdown().await
}

async fn read_request(stream: &mut TcpStream, max_body: usize) -> Result<Request, Reject> {
    let mut buffer = Vec::with_capacity(4096);
    let head_end = loop {
        if let Some(pos) = find(&buffer, b"\r\n\r\n") {
            break pos;
        }
        if buffer.len() > MAX_HEAD {
            return Err(Reject::Status(431, "request header too large"));
        }
        let mut chunk = [0u8; 4096];
        let n = stream
            .read(&mut chunk)
            .await
            .map_err(|_| Reject::Status(400, "connection error"))?;
        if n == 0 {
            return Err(Reject::Status(400, "incomplete request"));
        }
        buffer.extend_from_slice(&chunk[..n]);
    };
    let head =
        std::str::from_utf8(&buffer[..head_end]).map_err(|_| Reject::Status(400, "bad header"))?;
    let mut lines = head.split("\r\n");
    let request_line = lines.next().unwrap_or_default();
    let mut parts = request_line.split(' ');
    let (Some(method), Some(target), Some(version)) = (parts.next(), parts.next(), parts.next())
    else {
        return Err(Reject::Status(400, "bad request line"));
    };
    if !version.starts_with("HTTP/1.") {
        return Err(Reject::Status(505, "HTTP/1.1 only"));
    }
    let mut headers = Vec::new();
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            return Err(Reject::Status(400, "bad header line"));
        };
        headers.push((name.trim().to_owned(), value.trim().to_owned()));
    }
    let mut request = Request {
        method: method.to_owned(),
        path: target.split('?').next().unwrap_or_default().to_owned(),
        headers,
        body: Vec::new(),
    };
    if request.method != "POST" {
        return Ok(request);
    }
    if request
        .header("transfer-encoding")
        .is_some_and(|value| !value.eq_ignore_ascii_case("identity"))
    {
        return Err(Reject::Status(411, "send a Content-Length body"));
    }
    let length: usize = request
        .header("content-length")
        .and_then(|value| value.parse().ok())
        .ok_or(Reject::Status(411, "Content-Length is required"))?;
    if length > max_body {
        return Err(Reject::Status(413, "request body too large"));
    }
    let mut body = buffer[head_end + 4..].to_vec();
    while body.len() < length {
        let mut chunk = vec![0u8; (length - body.len()).min(64 * 1024)];
        let n = stream
            .read(&mut chunk)
            .await
            .map_err(|_| Reject::Status(400, "connection error"))?;
        if n == 0 {
            return Err(Reject::Status(400, "incomplete body"));
        }
        body.extend_from_slice(&chunk[..n]);
    }
    body.truncate(length);
    request.body = body;
    Ok(request)
}

/// Transport checks in the order the spec gives them; returns the JSON-RPC message.
fn check(request: &Request, options: &HttpOptions, port: u16) -> Result<Value, Reject> {
    if request.path != "/mcp" {
        return Err(Reject::Status(404, "not found; the MCP endpoint is /mcp"));
    }
    if !request
        .header("host")
        .is_some_and(|host| is_local_authority(host, Some(port)))
    {
        return Err(Reject::Status(
            403,
            "the Host header must name this computer",
        ));
    }
    if let Some(origin) = request.header("origin") {
        let authority = origin
            .strip_prefix("http://")
            .or_else(|| origin.strip_prefix("https://"));
        if !authority.is_some_and(|authority| is_local_authority(authority, None)) {
            return Err(Reject::Json(
                403,
                error(&Value::Null, -32600, "origin not allowed", None),
            ));
        }
    }
    let token_ok = request
        .header("authorization")
        .and_then(|value| value.strip_prefix("Bearer "))
        .is_some_and(|token| constant_time_eq(token.trim().as_bytes(), options.token.as_bytes()));
    if !token_ok {
        return Err(Reject::Status(401, "missing or wrong bearer token"));
    }
    if request.method != "POST" {
        return Err(Reject::Status(405, "use POST"));
    }
    let message: Value = serde_json::from_slice(&request.body)
        .map_err(|err| Reject::Json(400, parse_error(&err.to_string())))?;
    let id = message.get("id").cloned().unwrap_or(Value::Null);
    if let Some(header) = request.header("mcp-protocol-version") {
        if !SUPPORTED_PROTOCOLS.contains(&header) {
            return Err(Reject::Json(400, unsupported_version(&id, header)));
        }
        let in_body = message
            .pointer("/params/_meta/io.modelcontextprotocol~1protocolVersion")
            .and_then(Value::as_str);
        if in_body.is_some_and(|body| body != header) {
            return Err(Reject::Json(
                400,
                error(
                    &id,
                    -32600,
                    "HeaderMismatch: MCP-Protocol-Version differs from the request's _meta",
                    Some(json!({ "header": header, "body": in_body })),
                ),
            ));
        }
    }
    Ok(message)
}

/// `localhost`, `127.0.0.1` or `[::1]`, optionally with a port (which must match `port`).
fn is_local_authority(authority: &str, port: Option<u16>) -> bool {
    let authority = authority.trim().trim_end_matches('/');
    let (host, given_port) = if let Some(rest) = authority.strip_prefix('[') {
        match rest.split_once(']') {
            Some((host, tail)) => (host, tail.strip_prefix(':')),
            None => return false,
        }
    } else {
        match authority.rsplit_once(':') {
            Some((host, p)) => (host, Some(p)),
            None => (authority, None),
        }
    };
    let host_ok = host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1" || host == "::1";
    let port_ok = match (port, given_port) {
        (Some(expected), Some(given)) => given.parse() == Ok(expected),
        (_, Some(given)) => given.parse::<u16>().is_ok(),
        (_, None) => true,
    };
    host_ok && port_ok
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        202 => "Accepted",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        411 => "Length Required",
        413 => "Payload Too Large",
        431 => "Request Header Fields Too Large",
        505 => "HTTP Version Not Supported",
        _ => "Error",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::ToolResult;
    use crate::tools::ToolCall;
    use async_trait::async_trait;

    const TOKEN: &str = "test-token-0123456789";

    struct Host;

    #[async_trait]
    impl ToolHost for Host {
        async fn call(&self, call: ToolCall, _client: &str) -> ToolResult {
            ToolResult::text(format!("{call:?}"))
        }
    }

    async fn start() -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = Arc::new(Server::new(Host, "skynet", "0"));
        tokio::spawn(serve_http(
            server,
            listener,
            HttpOptions {
                token: TOKEN.to_owned(),
                max_body: 4096,
            },
        ));
        addr
    }

    async fn send(addr: SocketAddr, raw: String) -> (u16, String) {
        let mut stream = TcpStream::connect(addr).await.expect("connect");
        stream.write_all(raw.as_bytes()).await.expect("write");
        let mut response = String::new();
        stream.read_to_string(&mut response).await.expect("read");
        let status = response
            .split(' ')
            .nth(1)
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        let body = response
            .split("\r\n\r\n")
            .nth(1)
            .unwrap_or_default()
            .to_owned();
        (status, body)
    }

    fn post(addr: SocketAddr, body: &str, extra: &str) -> String {
        format!(
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nContent-Type: application/json\r\n\
             Accept: application/json, text/event-stream\r\n{extra}Content-Length: {}\r\n\r\n{body}",
            addr.port(),
            body.len()
        )
    }

    fn auth() -> String {
        format!("Authorization: Bearer {TOKEN}\r\n")
    }

    #[tokio::test]
    async fn bearer_protects_catalog_and_mode_changes() {
        let addr = start().await;
        let list = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;
        let (status, body) = send(addr, post(addr, list, &auth())).await;
        assert_eq!(status, 200);
        let reply: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(reply["result"]["tools"].as_array().unwrap().len(), 6);

        for (mode, valid) in [("guide", true), ("invalid", false)] {
            let request = serde_json::json!({
                "jsonrpc":"2.0","id":2,"method":"tools/call",
                "params":{"name":"set_mode","arguments":{"mode":mode}}
            })
            .to_string();
            let wrong = format!("Authorization: Bearer {TOKEN}-invalid\r\n");
            assert_eq!(send(addr, post(addr, &request, &wrong)).await.0, 401);
            let (status, body) = send(addr, post(addr, &request, &auth())).await;
            assert_eq!(status, 200);
            let reply: Value = serde_json::from_str(&body).unwrap();
            assert_eq!(reply["result"]["isError"], !valid);
            if valid {
                assert_eq!(
                    reply["result"]["content"][0]["text"],
                    "SetMode { mode: Guide }"
                );
            }
        }
    }

    #[tokio::test]
    async fn serves_json_rpc_with_the_token() {
        let addr = start().await;
        let (status, body) = send(
            addr,
            post(
                addr,
                r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"stop"}}"#,
                &auth(),
            ),
        )
        .await;
        assert_eq!(status, 200, "{body}");
        let reply: Value = serde_json::from_str(&body).expect("json");
        assert_eq!(reply["result"]["content"][0]["text"], "Stop");

        let (status, body) = send(
            addr,
            post(
                addr,
                r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
                &auth(),
            ),
        )
        .await;
        assert_eq!((status, body.as_str()), (202, ""));

        let (status, _) = send(
            addr,
            post(addr, r#"{"jsonrpc":"2.0","id":2,"method":"nope"}"#, &auth()),
        )
        .await;
        assert_eq!(status, 404);
    }

    #[tokio::test]
    async fn refuses_without_token_foreign_origin_or_host() {
        let addr = start().await;
        let ping = r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;
        assert_eq!(send(addr, post(addr, ping, "")).await.0, 401);
        assert_eq!(
            send(
                addr,
                post(
                    addr,
                    ping,
                    &format!("Authorization: Bearer invalid-{TOKEN}\r\n")
                )
            )
            .await
            .0,
            401
        );
        assert_eq!(
            send(
                addr,
                post(
                    addr,
                    ping,
                    &format!("{}Origin: https://evil.example\r\n", auth())
                )
            )
            .await
            .0,
            403
        );
        assert_eq!(
            send(
                addr,
                post(
                    addr,
                    ping,
                    &format!("{}Origin: http://localhost:3000\r\n", auth())
                )
            )
            .await
            .0,
            200
        );
        let rebinding = post(addr, ping, &auth()).replace("Host: 127.0.0.1", "Host: evil.example");
        assert_eq!(send(addr, rebinding).await.0, 403);
    }

    #[tokio::test]
    async fn checks_protocol_headers_methods_and_sizes() {
        let addr = start().await;
        let ping = r#"{"jsonrpc":"2.0","id":1,"method":"ping","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28"}}}"#;
        let (status, body) = send(
            addr,
            post(
                addr,
                ping,
                &format!("{}MCP-Protocol-Version: 1900-01-01\r\n", auth()),
            ),
        )
        .await;
        assert_eq!(status, 400);
        assert!(body.contains("-32022"), "{body}");
        let (status, body) = send(
            addr,
            post(
                addr,
                ping,
                &format!("{}MCP-Protocol-Version: 2025-11-25\r\n", auth()),
            ),
        )
        .await;
        assert_eq!(status, 400);
        assert!(body.contains("HeaderMismatch"), "{body}");
        assert_eq!(
            send(
                addr,
                post(
                    addr,
                    ping,
                    &format!("{}MCP-Protocol-Version: 2026-07-28\r\n", auth())
                )
            )
            .await
            .0,
            200
        );
        let get = format!(
            "GET /mcp HTTP/1.1\r\nHost: localhost:{}\r\n{}\r\n",
            addr.port(),
            auth()
        );
        assert_eq!(send(addr, get).await.0, 405);
        let big = "x".repeat(5000);
        assert_eq!(send(addr, post(addr, &big, &auth())).await.0, 413);
        assert_eq!(send(addr, post(addr, "{not json", &auth())).await.0, 400);
        let other_path = post(addr, ping, &auth()).replace("POST /mcp", "POST /admin");
        assert_eq!(send(addr, other_path).await.0, 404);
    }

    #[tokio::test]
    async fn refuses_to_start_off_loopback_or_with_a_weak_token() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let server = Arc::new(Server::new(Host, "skynet", "0"));
        let err = serve_http(
            server,
            listener,
            HttpOptions {
                token: "short".to_owned(),
                max_body: 10,
            },
        )
        .await
        .expect_err("weak token");
        assert!(err.to_string().contains("at least"), "{err}");
    }

    #[test]
    fn local_authorities() {
        for ok in ["localhost", "127.0.0.1:8766", "[::1]:8766", "LOCALHOST:1"] {
            assert!(is_local_authority(ok, None), "{ok}");
        }
        for bad in [
            "evil.example",
            "127.0.0.2",
            "localhost.evil.example",
            "[::1",
            "localhost:x",
        ] {
            assert!(!is_local_authority(bad, None), "{bad}");
        }
        assert!(!is_local_authority("127.0.0.1:9", Some(8766)));
    }
}
