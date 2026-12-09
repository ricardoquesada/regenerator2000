//! Streamable HTTP transport for the Model Context Protocol (MCP) server.
//!
//! This module bridges [`rmcp`] HTTP sessions to the main application thread over an
//! asynchronous [`McpRequest`] channel.

use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ErrorCode, Implementation,
    InitializeRequestParams, InitializeResult, ListResourcesResult, ListToolsResult,
    PaginatedRequestParams, ReadResourceRequestParams, ReadResourceResponse, ReadResourceResult,
    ServerCapabilities, ServerConfig, SubscriptionFilter,
};
use rmcp::service::{RequestContext, RoleServer};
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use rmcp::{ErrorData, ServerHandler};
use serde_json::Value;

use axum;
use rmcp::transport::streamable_http_server::session::local::{LocalSessionManager, SessionConfig};
use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::mpsc::Sender;
use tokio::sync::oneshot;

const MCP_SESSION_IDLE_TIMEOUT: Duration = Duration::from_secs(3600);

use crate::mcp::handler::{MCP_SERVER_DESCRIPTION, MCP_SERVER_INSTRUCTIONS, MCP_SERVER_NAME};
use crate::mcp::types::McpRequest;

/// Bridges [`rmcp::ServerHandler`] callbacks to the application thread via an [`McpRequest`] channel.
#[derive(Clone)]
pub struct RegeneratorOps {
    sender: Sender<McpRequest>,
}

impl RegeneratorOps {
    /// Creates a new [`RegeneratorOps`] handler that forwards MCP requests to `sender`.
    #[must_use]
    pub fn new(sender: Sender<McpRequest>) -> Self {
        Self { sender }
    }

    /// Sends an [`McpRequest`] over the channel and waits for the response.
    async fn send_request(&self, method: &str, params: Value) -> Result<Value, ErrorData> {
        let (tx, rx) = oneshot::channel();
        let request = McpRequest {
            method: method.to_string(),
            params,
            response_sender: tx,
        };

        self.sender
            .send(request)
            .await
            .map_err(|e| ErrorData::internal_error(format!("Failed to send request: {e}"), None))?;

        let response = rx.await.map_err(|e| {
            ErrorData::internal_error(format!("Failed to receive response: {e}"), None)
        })?;

        // Forward JSON-RPC error codes (such as `-32602` ambiguity rejections) and structured
        // `data` payloads (such as candidate `{region_id, offset, region_name}` lists) verbatim.
        if let Some(error) = response.error {
            Err(ErrorData::new(
                ErrorCode(error.code),
                error.message,
                error.data,
            ))
        } else {
            Ok(response.result.unwrap_or(Value::Null))
        }
    }
}

impl ServerHandler for RegeneratorOps {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_resources()
                .build(),
        )
        .with_server_info(
            Implementation::new(MCP_SERVER_NAME, env!("CARGO_PKG_VERSION"))
                .with_description(MCP_SERVER_DESCRIPTION),
        )
        .with_instructions(MCP_SERVER_INSTRUCTIONS)
    }

    fn accepted_subscription_filter(
        &self,
        requested: &SubscriptionFilter,
    ) -> Option<SubscriptionFilter> {
        Some(requested.clone())
    }

    async fn initialize(
        &self,
        request: InitializeRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<InitializeResult, ErrorData> {
        context.peer.set_peer_info(request.clone());
        self.send_request(
            "initialize",
            serde_json::to_value(&request).unwrap_or(Value::Null),
        )
        .await?;
        self.negotiate_initialize(&request)
    }

    async fn list_tools(
        &self,
        request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        let params = serde_json::to_value(request).unwrap_or(Value::Null);
        let val = self.send_request("tools/list", params).await?;
        serde_json::from_value(val).map_err(|e| {
            ErrorData::internal_error(format!("Failed to parse tools list: {e}"), None)
        })
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let params = serde_json::json!({
            "name": request.name,
            "arguments": request.arguments
        });

        let val = self.send_request("tools/call", params).await?;
        let result: CallToolResult = serde_json::from_value(val).map_err(|e| {
            ErrorData::internal_error(format!("Failed to parse tool result: {e}"), None)
        })?;
        Ok(CallToolResponse::Complete(result))
    }

    async fn list_resources(
        &self,
        request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, ErrorData> {
        let params = serde_json::to_value(request).unwrap_or(Value::Null);
        let val = self.send_request("resources/list", params).await?;
        serde_json::from_value(val).map_err(|e| {
            ErrorData::internal_error(format!("Failed to parse resources list: {e}"), None)
        })
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, ErrorData> {
        let params = serde_json::json!({ "uri": request.uri });
        let val = self.send_request("resources/read", params).await?;
        let result: ReadResourceResult = serde_json::from_value(val).map_err(|e| {
            ErrorData::internal_error(format!("Failed to parse read resource result: {e}"), None)
        })?;
        Ok(ReadResourceResponse::Complete(result))
    }
}

/// Runs the MCP HTTP server on `port`.
///
/// # Errors
///
/// Returns an [`io::Error`] if the server cannot bind to `port` or encounters an I/O error.
pub async fn run_server(port: u16, sender: Sender<McpRequest>) -> io::Result<()> {
    let (_tx, rx) = oneshot::channel();
    run_server_with_shutdown(port, sender, rx).await
}

/// Runs the MCP HTTP server on `port` until `shutdown_rx` resolves.
///
/// # Errors
///
/// Returns an [`io::Error`] if the server cannot bind to `port` or encounters an I/O error.
pub async fn run_server_with_shutdown(
    port: u16,
    sender: Sender<McpRequest>,
    shutdown_rx: oneshot::Receiver<()>,
) -> io::Result<()> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let listener = TcpListener::bind(addr).await?;
    serve_listener_with_shutdown(listener, sender, shutdown_rx).await
}

/// Serves the MCP HTTP router on a bound [`TcpListener`] until `shutdown_rx` resolves.
///
/// This function separates socket binding from request handling. Callers can verify that the
/// TCP port bound before they emit a server start event, and tests can bind to `127.0.0.1:0`
/// without port collisions.
///
/// # Errors
///
/// Returns an [`io::Error`] if [`axum::serve()`] encounters an I/O error.
pub async fn serve_listener_with_shutdown(
    listener: TcpListener,
    sender: Sender<McpRequest>,
    shutdown_rx: oneshot::Receiver<()>,
) -> io::Result<()> {
    let handler = RegeneratorOps::new(sender);
    let handler_clone = handler.clone();

    // Use a finite 1-hour idle timeout so long-lived desktop MCP sessions stay open
    // while abandoned sessions are eventually reaped.
    let session_manager = Arc::new({
        let mut mgr = LocalSessionManager::default();
        let mut sc = SessionConfig::default();
        sc.keep_alive = Some(MCP_SESSION_IDLE_TIMEOUT);
        mgr.session_config = sc;
        mgr
    });

    // Disable SSE retry priming events because some MCP clients parse every SSE event
    // payload as JSON-RPC and reject empty `retry:` events.
    // Enforce Origin validation to block cross-origin browser CSRF against localhost.
    let mut config = StreamableHttpServerConfig::default().enforce_origin_validation();
    config.sse_retry = None;
    let cancel_token = config.cancellation_token.clone();
    let service =
        StreamableHttpService::new(move || Ok(handler_clone.clone()), session_manager, config);

    let app = axum::Router::new().nest_service("/mcp", service);

    if let Ok(local_addr) = listener.local_addr() {
        log::info!(
            "MCP Live Server active on http://127.0.0.1:{}/mcp",
            local_addr.port()
        );
    }

    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            let _ = shutdown_rx.await;
            cancel_token.cancel();
        })
        .await?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rmcp::model::{ClientCapabilities, DiscoverResult, ProtocolVersion};
    use tokio::sync::mpsc;

    fn dummy_ops() -> RegeneratorOps {
        let (tx, _rx) = mpsc::channel(1);
        RegeneratorOps::new(tx)
    }

    #[test]
    fn get_info_advertises_tools_resources_and_metadata() {
        let ops = dummy_ops();
        let info = ops.get_info();

        assert!(info.capabilities.tools.is_some());
        assert!(info.capabilities.resources.is_some());
        assert_eq!(info.server_info.name, MCP_SERVER_NAME);
        assert_eq!(
            info.server_info.description.as_deref(),
            Some(MCP_SERVER_DESCRIPTION)
        );
        assert_eq!(info.instructions.as_deref(), Some(MCP_SERVER_INSTRUCTIONS));
    }

    #[test]
    fn discover_result_from_server_info_preserves_capabilities() {
        let ops = dummy_ops();
        let discover = DiscoverResult::from_server_info(
            ops.supported_protocol_versions().into_owned(),
            ops.get_info(),
        );

        assert!(
            discover
                .supported_versions
                .contains(&ProtocolVersion::V_2026_07_28)
        );
        assert!(discover.capabilities.tools.is_some());
        assert!(discover.capabilities.resources.is_some());
        assert_eq!(
            discover.instructions.as_deref(),
            Some(MCP_SERVER_INSTRUCTIONS)
        );
        let server_info = discover.server_info().expect("server_info in _meta");
        assert_eq!(server_info.name, MCP_SERVER_NAME);
    }

    #[test]
    fn negotiate_initialize_supports_legacy_protocol_versions() {
        let ops = dummy_ops();
        let req = InitializeRequestParams::new(
            ClientCapabilities::default(),
            Implementation::new("test-client", "1.0.0"),
        )
        .with_protocol_version(ProtocolVersion::V_2024_11_05);

        let result = ops
            .negotiate_initialize(&req)
            .expect("negotiate_initialize should succeed");
        assert_eq!(result.protocol_version, ProtocolVersion::V_2024_11_05);
        assert!(result.capabilities.tools.is_some());
        assert!(result.capabilities.resources.is_some());
        assert_eq!(result.server_info.name, MCP_SERVER_NAME);
    }

    #[test]
    fn accepted_subscription_filter_accepts_client_subscriptions() {
        let ops = dummy_ops();
        let mut filter = SubscriptionFilter::default();
        filter.tools_list_changed = Some(true);

        let accepted = ops
            .accepted_subscription_filter(&filter)
            .expect("subscriptions/listen must be accepted");
        assert_eq!(accepted.tools_list_changed, Some(true));
    }

    async fn send_raw_bytes(stream: &tokio::net::TcpStream, bytes: &[u8]) {
        let mut written = 0;
        while written < bytes.len() {
            stream.writable().await.expect("socket writable");
            match stream.try_write(&bytes[written..]) {
                Ok(n) => written += n,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
                Err(e) => panic!("write failed: {e}"),
            }
        }
    }

    async fn read_http_head(stream: &tokio::net::TcpStream) -> String {
        let mut buf = Vec::new();
        let mut tmp = [0u8; 4096];
        loop {
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                return String::from_utf8_lossy(&buf[..pos + 4]).into_owned();
            }
            stream.readable().await.expect("socket readable");
            match stream.try_read(&mut tmp) {
                Ok(0) => return String::from_utf8_lossy(&buf).into_owned(),
                Ok(n) => buf.extend_from_slice(&tmp[..n]),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
                Err(e) => panic!("read failed: {e}"),
            }
        }
    }

    #[tokio::test]
    async fn serve_rejects_disallowed_origin_with_forbidden() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind ephemeral listener");
        let port = listener.local_addr().expect("local_addr").port();
        let (req_tx, _req_rx) = mpsc::channel(8);
        let (shutdown_tx, shutdown_rx) = oneshot::channel();

        let server = tokio::spawn(async move {
            serve_listener_with_shutdown(listener, req_tx, shutdown_rx).await
        });

        let stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .expect("connect to test server");
        let body = r#"{"jsonrpc":"2.0","method":"initialize","params":{},"id":1}"#;
        let req = format!(
            "POST /mcp HTTP/1.1\r\n\
             Host: 127.0.0.1:{port}\r\n\
             Origin: https://evil.example\r\n\
             Accept: application/json, text/event-stream\r\n\
             Content-Type: application/json\r\n\
             Content-Length: {}\r\n\
             Connection: close\r\n\
             \r\n\
             {body}",
            body.len()
        );
        send_raw_bytes(&stream, req.as_bytes()).await;
        let head = read_http_head(&stream).await;
        assert!(
            head.starts_with("HTTP/1.1 403 Forbidden"),
            "expected 403 Forbidden for evil Origin, got:\n{head}"
        );

        let _ = shutdown_tx.send(());
        let res = tokio::time::timeout(Duration::from_secs(2), server)
            .await
            .expect("server should shut down within timeout")
            .expect("server task should not panic");
        res.expect("server should exit cleanly");
    }

    #[tokio::test]
    async fn serve_shuts_down_promptly_with_open_sse_stream() {
        use crate::mcp::types::McpResponse;

        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind ephemeral listener");
        let port = listener.local_addr().expect("local_addr").port();
        let (req_tx, mut req_rx) = mpsc::channel::<McpRequest>(8);
        let (shutdown_tx, shutdown_rx) = oneshot::channel();

        let responder = tokio::spawn(async move {
            while let Some(req) = req_rx.recv().await {
                let _ = req.response_sender.send(McpResponse {
                    result: Some(Value::Null),
                    error: None,
                });
            }
        });

        let server = tokio::spawn(async move {
            serve_listener_with_shutdown(listener, req_tx, shutdown_rx).await
        });

        // 1. Send valid `initialize` POST without Origin header.
        let init_stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .expect("connect for initialize");
        let init_body = serde_json::json!({
            "jsonrpc": "2.0",
            "method": "initialize",
            "params": {
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": { "name": "test", "version": "1.0" }
            },
            "id": 1
        })
        .to_string();
        let init_req = format!(
            "POST /mcp HTTP/1.1\r\n\
             Host: 127.0.0.1:{port}\r\n\
             Accept: application/json, text/event-stream\r\n\
             Content-Type: application/json\r\n\
             Content-Length: {}\r\n\
             Connection: close\r\n\
             \r\n\
             {init_body}",
            init_body.len()
        );
        send_raw_bytes(&init_stream, init_req.as_bytes()).await;
        let init_head = read_http_head(&init_stream).await;
        assert!(
            init_head.starts_with("HTTP/1.1 200 OK"),
            "expected 200 OK on initialize, got:\n{init_head}"
        );
        let session_id = init_head
            .lines()
            .find_map(|line| {
                let (k, v) = line.split_once(':')?;
                if k.trim().eq_ignore_ascii_case("mcp-session-id") {
                    Some(v.trim().to_string())
                } else {
                    None
                }
            })
            .expect("initialize response must include Mcp-Session-Id");
        drop(init_stream);

        // 2. Open GET /mcp SSE stream and keep it open across shutdown.
        let sse_stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .expect("connect for SSE stream");
        let sse_req = format!(
            "GET /mcp HTTP/1.1\r\n\
             Host: 127.0.0.1:{port}\r\n\
             Accept: text/event-stream\r\n\
             Mcp-Session-Id: {session_id}\r\n\
             \r\n"
        );
        send_raw_bytes(&sse_stream, sse_req.as_bytes()).await;
        let sse_head = read_http_head(&sse_stream).await;
        assert!(
            sse_head.starts_with("HTTP/1.1 200 OK"),
            "expected 200 OK on SSE GET, got:\n{sse_head}"
        );

        // 3. Signal shutdown while SSE stream is still open; server must terminate promptly.
        shutdown_tx.send(()).expect("send shutdown");
        let res = tokio::time::timeout(Duration::from_secs(2), server)
            .await
            .expect("server with open SSE stream must shut down within 2 seconds")
            .expect("server task should not panic");
        res.expect("server should exit cleanly");

        drop(sse_stream);
        responder.abort();
    }
}
