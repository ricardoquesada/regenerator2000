//! Standard input/output (stdio) transport loops for the MCP server.
//!
//! This module reads newline-delimited JSON-RPC 2.0 requests from `stdin`, dispatches them
//! to the MCP handler, and writes JSON-RPC 2.0 responses to `stdout`.

use crate::mcp::handler::handle_method;
use crate::mcp::tools::common::make_mcp_error;
use crate::mcp::types::{McpError, McpResponse};
use crate::state::AppState;
use crate::view_state::CoreViewState;
use serde_json::{Value, json};
use std::io::{self, BufRead, Write};

/// Parsed fields of a JSON-RPC 2.0 message line.
#[derive(Debug)]
struct ParsedRpcMessage {
    /// Request identifier (`None` when the message is a JSON-RPC 2.0 notification).
    id: Option<Value>,
    /// Method name string.
    method: String,
    /// Method parameter payload.
    params: Value,
}

/// Parses a single non-empty line of JSON-RPC 2.0 input into a [`ParsedRpcMessage`].
///
/// Returns `Err((id, error))` with JSON-RPC `-32700` on malformed JSON or `-32600` when the
/// payload is not a JSON object with a string `"method"` field.
fn parse_rpc_line(line: &str) -> Result<ParsedRpcMessage, (Value, McpError)> {
    let payload: Value = serde_json::from_str(line).map_err(|e| {
        (
            Value::Null,
            make_mcp_error(-32700, format!("Parse error: {e}")),
        )
    })?;
    let Some(obj) = payload.as_object() else {
        return Err((
            Value::Null,
            make_mcp_error(-32600, "Invalid Request: expected JSON object"),
        ));
    };
    let id = obj.get("id").cloned();
    let Some(method) = obj.get("method").and_then(Value::as_str) else {
        return Err((
            id.unwrap_or(Value::Null),
            make_mcp_error(-32600, "Invalid Request: missing string 'method'"),
        ));
    };
    let params = obj.get("params").cloned().unwrap_or(Value::Null);
    Ok(ParsedRpcMessage {
        id,
        method: method.to_string(),
        params,
    })
}

/// Formats an [`McpResponse`] and request `id` as a JSON-RPC 2.0 response object.
#[must_use]
fn format_rpc_response(id: &Value, response: McpResponse) -> Value {
    if let Some(error) = response.error {
        json!({
            "jsonrpc": "2.0",
            "error": {
                "code": error.code,
                "message": error.message,
                "data": error.data
            },
            "id": id
        })
    } else {
        json!({
            "jsonrpc": "2.0",
            "result": response.result,
            "id": id
        })
    }
}

/// Writes a JSON-RPC response line to standard output and flushes the stream.
///
/// Returns `Err` if `stdout` is closed (such as `EPIPE`) instead of panicking.
fn write_rpc_response(id: &Value, response: McpResponse) -> io::Result<()> {
    let json_resp = format_rpc_response(id, response);
    let mut stdout = io::stdout().lock();
    writeln!(stdout, "{json_resp}")?;
    stdout.flush()
}

/// Runs the synchronous headless MCP stdio loop directly against `app_state` and `view_state`.
pub fn run_headless_stdio_loop(mut app_state: AppState, mut view_state: CoreViewState) {
    let stdin = io::stdin();
    let mut reader = stdin.lock();
    let mut line = String::new();

    while reader.read_line(&mut line).unwrap_or(0) > 0 {
        if !line.trim().is_empty() {
            match parse_rpc_line(&line) {
                Ok(msg) => {
                    let response =
                        handle_method(&msg.method, &msg.params, &mut app_state, &mut view_state);
                    if let Some(ref id) = msg.id
                        && write_rpc_response(id, response).is_err()
                    {
                        break;
                    }
                }
                Err((id, err)) => {
                    let response = McpResponse {
                        result: None,
                        error: Some(err),
                    };
                    if write_rpc_response(&id, response).is_err() {
                        break;
                    }
                }
            }
        }
        line.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::tools::common::{make_app_state, make_view_state};

    #[test]
    fn test_parse_rpc_line_request_and_notification() {
        let req = parse_rpc_line(r#"{"jsonrpc":"2.0","id":7,"method":"ping","params":{}}"#)
            .expect("valid request should parse");
        assert_eq!(req.id, Some(json!(7)));
        assert_eq!(req.method, "ping");

        // JSON-RPC notifications omit "id" and must keep `id == None` so no response is emitted.
        let notif = parse_rpc_line(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)
            .expect("valid notification should parse");
        assert!(notif.id.is_none());
        assert_eq!(notif.method, "notifications/initialized");

        let (parse_id, parse_err) =
            parse_rpc_line("not json").expect_err("malformed JSON must return parse error");
        assert_eq!(parse_id, Value::Null);
        assert_eq!(parse_err.code, -32700);

        let (invalid_id, invalid_err) = parse_rpc_line(r#"{"jsonrpc":"2.0","id":1}"#)
            .expect_err("missing method must return invalid request");
        assert_eq!(invalid_id, json!(1));
        assert_eq!(invalid_err.code, -32600);

        let (arr_id, arr_err) =
            parse_rpc_line("[1, 2, 3]").expect_err("non-object JSON must return invalid request");
        assert_eq!(arr_id, Value::Null);
        assert_eq!(arr_err.code, -32600);
    }

    #[test]
    fn test_format_rpc_response_success_and_error() {
        let mut app_state = make_app_state(0x1000, 16);
        let mut view_state = make_view_state();

        let ok_resp = handle_method("ping", &Value::Null, &mut app_state, &mut view_state);
        let ok_json = format_rpc_response(&json!(1), ok_resp);
        assert_eq!(ok_json["jsonrpc"], "2.0");
        assert_eq!(ok_json["id"], 1);
        assert_eq!(ok_json["result"], json!({}));

        let err_resp = handle_method("unknown", &Value::Null, &mut app_state, &mut view_state);
        let err_json = format_rpc_response(&json!(2), err_resp);
        assert_eq!(err_json["jsonrpc"], "2.0");
        assert_eq!(err_json["id"], 2);
        assert_eq!(err_json["error"]["code"], -32601);
    }
}
