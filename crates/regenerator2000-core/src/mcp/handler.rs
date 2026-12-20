//! Central Model Context Protocol (MCP) request handler and tool dispatcher.
//!
//! This module processes JSON-RPC protocol requests ([`McpRequest`]), initializes sessions,
//! lists tools and resources, and dispatches tool calls to analysis, navigation, modification,
//! and session tool submodules.

use crate::action_handlers::DisassemblyViewAnchor;
use crate::config::SystemConfig;
use crate::mcp::tools::common::make_mcp_error;
use crate::mcp::tools::{analysis_tools, modification_tools, navigation_tools, session_tools};
use crate::mcp::types::{McpError, McpRequest, McpResponse};
use crate::state::AppState;
#[cfg(test)]
use crate::state::{Addr, BlockType, Label, LabelKind, LabelType, Location};
use crate::view_state::CoreViewState;
use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use serde_json::{Value, json};

/// Canonical MCP server name for initialization and discovery responses.
pub const MCP_SERVER_NAME: &str = "regenerator2000-core-mcp";

/// Human-readable description of the Regenerator 2000 MCP server.
pub const MCP_SERVER_DESCRIPTION: &str = "An interactive disassembler for MOS 6502 assembly.";

/// System instructions for MCP clients that connect to Regenerator 2000.
pub const MCP_SERVER_INSTRUCTIONS: &str = "You are an expert MOS 6502 assembly programmer. Assume the code is 6502 assembly unless stated otherwise.";

/// Processes a Model Context Protocol [`McpRequest`] and returns an [`McpResponse`].
///
/// This function handles the `initialize`, `notifications/initialized`, `ping`, `tools/list`,
/// `resources/list`, `tools/call`, and `resources/read` methods.
#[must_use]
pub fn handle_request(
    req: &McpRequest,
    app_state: &mut AppState,
    view_state: &mut CoreViewState,
) -> McpResponse {
    handle_method(&req.method, &req.params, app_state, view_state)
}

/// Processes a JSON-RPC method call directly without an [`McpRequest`] channel wrapper.
#[must_use]
pub(crate) fn handle_method(
    method: &str,
    params: &Value,
    app_state: &mut AppState,
    view_state: &mut CoreViewState,
) -> McpResponse {
    let result = match method {
        "initialize" => {
            let protocol_version = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or("2024-11-05");
            Ok(json!({
                "protocolVersion": protocol_version,
                "serverInfo": {
                    "name": MCP_SERVER_NAME,
                    "version": env!("CARGO_PKG_VERSION"),
                    "description": MCP_SERVER_DESCRIPTION
                },
                "instructions": MCP_SERVER_INSTRUCTIONS,
                "capabilities": {
                    "tools": {},
                    "resources": {}
                }
            }))
        }
        "notifications/initialized" => Ok(json!(true)),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(list_tools(&app_state.system_config)),
        "resources/list" => Ok(list_resources()),
        "tools/call" => handle_tool_call(params, app_state, view_state),
        "resources/read" => handle_resource_read(params, app_state),
        _ => Err(make_mcp_error(
            -32601,
            format!("Method not found: {method}"),
        )),
    };

    match result {
        Ok(val) => McpResponse {
            result: Some(val),
            error: None,
        },
        Err(err) => McpResponse {
            result: None,
            error: Some(err),
        },
    }
}

/// Collects tool schemas from all tool submodules into a JSON list response.
fn list_tools(system_config: &SystemConfig) -> Value {
    let mut tools = Vec::new();

    tools.extend(analysis_tools::tool_schemas(system_config));
    tools.extend(navigation_tools::tool_schemas());
    tools.extend(modification_tools::tool_schemas());
    tools.extend(session_tools::tool_schemas());

    tools.push(json!({
        "name": "r2000_batch_execute",
        "description": "Execute multiple tool calls sequentially in a single request. Use this tool only when you have 5 or more independent operations to run at once.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "calls": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "name": { "type": "string", "description": "Name of the tool to execute." },
                            "arguments": { "type": "object", "description": "Arguments for the tool." }
                        },
                        "required": ["name", "arguments"]
                    },
                    "description": "List of tool calls to execute sequentially."
                }
            },
            "required": ["calls"]
        }
    }));

    json!({ "tools": tools })
}

/// Extracts parameters from a `tools/call` request and executes the requested tool.
///
/// # Errors
///
/// Returns [`McpError`] if `"name"` is missing or if tool execution fails.
fn handle_tool_call(
    params: &Value,
    app_state: &mut AppState,
    view_state: &mut CoreViewState,
) -> Result<Value, McpError> {
    let name = params
        .get("name")
        .and_then(|v| v.as_str())
        .ok_or_else(|| make_mcp_error(-32602, "Missing 'name' in tools/call"))?;

    let default_args = json!({});
    let args = params.get("arguments").unwrap_or(&default_args);

    handle_tool_call_internal(name, args, app_state, view_state)
}

/// Dispatches an MCP tool call to the matching submodule or executes a batch call recursively.
///
/// # Errors
///
/// Returns [`McpError`] if `name` is unknown or if the tool execution fails.
pub(crate) fn handle_tool_call_internal(
    name: &str,
    args: &Value,
    app_state: &mut AppState,
    view_state: &mut CoreViewState,
) -> Result<Value, McpError> {
    if name == "r2000_batch_execute" {
        const MAX_BATCH_CALLS: usize = 256;

        let calls = args
            .get("calls")
            .and_then(|v| v.as_array())
            .ok_or_else(|| make_mcp_error(-32602, "Missing 'calls' array"))?;

        if calls.len() > MAX_BATCH_CALLS {
            return Err(make_mcp_error(
                -32602,
                format!(
                    "Batch size {} exceeds maximum of {MAX_BATCH_CALLS} calls",
                    calls.len()
                ),
            ));
        }

        let mut validated_calls = Vec::with_capacity(calls.len());
        let default_args = json!({});
        for call in calls {
            let tool_name = call
                .get("name")
                .and_then(|v| v.as_str())
                .ok_or_else(|| make_mcp_error(-32602, "Missing 'name' in call"))?;
            if tool_name == "r2000_batch_execute" {
                return Err(make_mcp_error(
                    -32602,
                    "Nested r2000_batch_execute is not supported",
                ));
            }
            let tool_args = call.get("arguments").unwrap_or(&default_args);
            validated_calls.push((tool_name, tool_args));
        }

        let mut results = Vec::with_capacity(validated_calls.len());
        for (tool_name, tool_args) in validated_calls {
            match handle_tool_call_internal(tool_name, tool_args, app_state, view_state) {
                Ok(val) => results.push(json!({ "status": "success", "result": val })),
                Err(err) => results.push(json!({ "status": "error", "error": err })),
            }
        }

        return Ok(json!({
            "content": [{
                "type": "text",
                "text": serde_json::to_string_pretty(&results).unwrap_or_default()
            }]
        }));
    }

    if name == "r2000_add_scope" {
        let anchor = DisassemblyViewAnchor::capture(app_state, view_state);
        if let Some(res) = analysis_tools::handle_call(name, args, app_state, view_state) {
            if res.is_ok() {
                anchor.restore(app_state, view_state);
            }
            return res;
        }
    } else if let Some(res) = analysis_tools::handle_call(name, args, app_state, view_state) {
        return res;
    }

    if let Some(res) = navigation_tools::handle_call(name, args, app_state, view_state) {
        return res;
    }

    {
        let anchor = DisassemblyViewAnchor::capture(app_state, view_state);
        if let Some(res) = modification_tools::handle_call(name, args, app_state) {
            if res.is_ok() {
                anchor.restore(app_state, view_state);
            }
            return res;
        }
    }

    if matches!(name, "r2000_undo" | "r2000_redo") {
        let anchor = DisassemblyViewAnchor::capture(app_state, view_state);
        if let Some(res) = session_tools::handle_call(name, args, app_state, view_state) {
            if res.is_ok() {
                anchor.restore(app_state, view_state);
            }
            return res;
        }
    } else if let Some(res) = session_tools::handle_call(name, args, app_state, view_state) {
        return res;
    }

    Err(make_mcp_error(-32601, format!("Unknown tool: {name}")))
}

/// Returns the list of available MCP resource definitions.
fn list_resources() -> Value {
    json!({
        "resources": [
            {
                "uri": "binary://main",
                "name": "Main Binary Data",
                "description": "The raw PRG binary payload (with a 2-byte load address header) encoded as a base64 blob.",
                "mimeType": "application/octet-stream"
            },
            {
                "uri": "disassembly://current",
                "name": "Current Disassembly View",
                "description": "The complete disassembled text of the active binary file.",
                "mimeType": "text/x-asm"
            },
            {
                "uri": "hexdump://current",
                "name": "Current Hexdump View",
                "description": "The formatted memory hexdump of the active binary file.",
                "mimeType": "text/plain"
            },
            {
                "uri": "symbols://current",
                "name": "Defined Symbols List",
                "description": "All labels, functions, and symbols defined in the current disassembly session.",
                "mimeType": "application/json"
            },
            {
                "uri": "comments://current",
                "name": "Defined Comments List",
                "description": "All user line and side comments in the current disassembly session.",
                "mimeType": "application/json"
            },
            {
                "uri": "blocks://current",
                "name": "Memory Blocks List",
                "description": "All memory block classifications and their byte ranges.",
                "mimeType": "application/json"
            }
        ]
    })
}

/// Processes `resources/read` JSON-RPC requests for registered resource URIs.
///
/// # Errors
///
/// Returns [`McpError`] if `"uri"` is missing or unknown.
fn handle_resource_read(params: &Value, app_state: &mut AppState) -> Result<Value, McpError> {
    let uri = params
        .get("uri")
        .and_then(|v| v.as_str())
        .ok_or_else(|| make_mcp_error(-32602, "Missing 'uri' in resources/read"))?;

    if uri == "binary://main" {
        let mut payload = Vec::with_capacity(2 + app_state.raw_data.len());
        payload.extend_from_slice(&app_state.origin().0.to_le_bytes());
        payload.extend_from_slice(&app_state.raw_data);
        let blob_b64 = BASE64_STANDARD.encode(&payload);
        return Ok(json!({
            "contents": [{
                "uri": "binary://main",
                "mimeType": "application/octet-stream",
                "blob": blob_b64
            }]
        }));
    }

    let (mime_type, text) = match uri {
        "disassembly://current" => (
            "text/x-asm",
            analysis_tools::get_full_disassembly_text(app_state),
        ),
        "hexdump://current" => (
            "text/plain",
            analysis_tools::get_full_hexdump_text(app_state),
        ),
        "symbols://current" => {
            let symbols = analysis_tools::get_symbols_impl(app_state, &json!({}))?;
            (
                "application/json",
                serde_json::to_string_pretty(&symbols).unwrap_or_default(),
            )
        }
        "comments://current" => {
            let comments = analysis_tools::get_comments_impl(app_state, &json!({}))?;
            (
                "application/json",
                serde_json::to_string_pretty(&comments).unwrap_or_default(),
            )
        }
        "blocks://current" => {
            let blocks = analysis_tools::get_blocks_impl(app_state, None);
            (
                "application/json",
                serde_json::to_string_pretty(&blocks).unwrap_or_default(),
            )
        }
        _ => {
            return Err(make_mcp_error(-32602, format!("Resource not found: {uri}")));
        }
    };

    Ok(json!({
        "contents": [{
            "uri": uri,
            "mimeType": mime_type,
            "text": text
        }]
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::tools::common::{make_app_state, make_view_state};
    use tokio::sync::oneshot;

    #[test]
    fn test_handle_request_initialize() {
        let mut app_state = make_app_state(0x1000, 256);
        let mut view_state = make_view_state();
        let (tx, _rx) = oneshot::channel();
        let req = McpRequest {
            method: "initialize".to_string(),
            params: json!({}),
            response_sender: tx,
        };

        let resp = handle_request(&req, &mut app_state, &mut view_state);
        assert!(resp.error.is_none());
        assert!(resp.result.is_some());
    }

    #[test]
    fn test_handle_request_list_tools() {
        let mut app_state = make_app_state(0x1000, 256);
        let mut view_state = make_view_state();
        let (tx, _rx) = oneshot::channel();
        let req = McpRequest {
            method: "tools/list".to_string(),
            params: json!({}),
            response_sender: tx,
        };

        let resp = handle_request(&req, &mut app_state, &mut view_state);
        assert!(resp.error.is_none());
        let res = resp
            .result
            .expect("tools/list response should contain result");
        assert!(
            res.get("tools")
                .expect("tools field")
                .as_array()
                .expect("tools should be JSON array")
                .len()
                >= 20
        );
    }

    #[test]
    fn test_binary_main_resource() {
        let mut app_state = make_app_state(0x1000, 4);
        app_state.raw_data = vec![0x01, 0x02, 0x03, 0x04];
        let mut view_state = make_view_state();

        // 1. Verify resource listing includes binary://main
        let (tx1, _rx1) = oneshot::channel();
        let list_req = McpRequest {
            method: "resources/list".to_string(),
            params: json!({}),
            response_sender: tx1,
        };
        let list_resp = handle_request(&list_req, &mut app_state, &mut view_state);
        assert!(list_resp.error.is_none());
        let list_val = list_resp
            .result
            .expect("resources/list response should contain result");
        let resources = list_val
            .get("resources")
            .expect("resources field")
            .as_array()
            .expect("resources should be JSON array");
        let binary_res = resources
            .iter()
            .find(|r| r.get("uri").and_then(|u| u.as_str()) == Some("binary://main"))
            .expect("binary://main should be listed in resources");
        assert_eq!(
            binary_res
                .get("name")
                .expect("resource name field")
                .as_str()
                .expect("name should be string"),
            "Main Binary Data"
        );
        assert_eq!(
            binary_res
                .get("mimeType")
                .expect("resource mimeType field")
                .as_str()
                .expect("mimeType should be string"),
            "application/octet-stream"
        );

        // 2. Verify reading binary://main returns base64 blob containing origin header + raw data
        let (tx2, _rx2) = oneshot::channel();
        let read_req = McpRequest {
            method: "resources/read".to_string(),
            params: json!({ "uri": "binary://main" }),
            response_sender: tx2,
        };
        let read_resp = handle_request(&read_req, &mut app_state, &mut view_state);
        assert!(read_resp.error.is_none());
        let read_val = read_resp
            .result
            .expect("resources/read response should contain result");
        let contents = read_val
            .get("contents")
            .expect("contents field")
            .as_array()
            .expect("contents should be JSON array");
        assert_eq!(contents.len(), 1);
        let content = &contents[0];
        assert_eq!(
            content
                .get("uri")
                .expect("content uri field")
                .as_str()
                .expect("uri should be string"),
            "binary://main"
        );
        assert_eq!(
            content
                .get("mimeType")
                .expect("content mimeType field")
                .as_str()
                .expect("mimeType should be string"),
            "application/octet-stream"
        );

        let blob_b64 = content
            .get("blob")
            .expect("content blob field")
            .as_str()
            .expect("blob should be string");
        let decoded = BASE64_STANDARD
            .decode(blob_b64)
            .expect("blob should be valid base64");

        // Expected: 2-byte origin 0x1000 (0x00, 0x10) + [0x01, 0x02, 0x03, 0x04]
        assert_eq!(decoded, vec![0x00, 0x10, 0x01, 0x02, 0x03, 0x04]);
    }

    #[test]
    fn test_comments_current_resource() {
        let mut app_state = make_app_state(0x1000, 256);
        let mut view_state = make_view_state();

        app_state.annotations.update(Location::Offset(0), |e| {
            e.user_line_comment = Some("Resource comment test".to_string());
        });

        let (tx, _rx) = oneshot::channel();
        let read_req = McpRequest {
            method: "resources/read".to_string(),
            params: json!({ "uri": "comments://current" }),
            response_sender: tx,
        };

        let resp = handle_request(&read_req, &mut app_state, &mut view_state);
        assert!(resp.error.is_none());
        let val = resp
            .result
            .expect("resources/read response should contain result");
        let contents = val
            .get("contents")
            .expect("contents field")
            .as_array()
            .expect("contents should be JSON array");
        assert_eq!(contents[0]["mimeType"], "application/json");
        assert!(
            contents[0]["text"]
                .as_str()
                .expect("resource text should be string")
                .contains("Resource comment test")
        );
    }

    #[test]
    fn test_64kb_resource_read_disassembly_and_hexdump() {
        let mut app_state = make_app_state(0x0000, 65536);
        let mut view_state = make_view_state();

        let (tx1, _rx1) = oneshot::channel();
        let req1 = McpRequest {
            method: "resources/read".to_string(),
            params: json!({ "uri": "disassembly://current" }),
            response_sender: tx1,
        };
        let resp1 = handle_request(&req1, &mut app_state, &mut view_state);
        assert!(resp1.error.is_none());
        let text1 = resp1
            .result
            .expect("resources/read response should contain result")["contents"][0]["text"]
            .as_str()
            .expect("resource text should be string")
            .to_string();
        assert!(text1.contains("* = $0000"));
        assert!(text1.contains("$FFFF"));

        let (tx2, _rx2) = oneshot::channel();
        let req2 = McpRequest {
            method: "resources/read".to_string(),
            params: json!({ "uri": "hexdump://current" }),
            response_sender: tx2,
        };
        let resp2 = handle_request(&req2, &mut app_state, &mut view_state);
        assert!(resp2.error.is_none());
        let text2 = resp2
            .result
            .expect("resources/read response should contain result")["contents"][0]["text"]
            .as_str()
            .expect("resource text should be string")
            .to_string();
        assert!(text2.contains("$0000:"));
        assert!(text2.contains("$FFF0:"));
    }

    #[test]
    fn test_mcp_mutating_calls_reanchor_cursor_and_selection_when_preamble_shrinks() {
        let mut app_state = make_app_state(0x1000, 5);
        app_state.settings.all_labels = true;
        // $1000: LDA ($FB),Y (B1 FB), $1002: STA $FC (85 FC), $1004: RTS (60)
        app_state.raw_data = vec![0xB1, 0xFB, 0x85, 0xFC, 0x60];
        app_state.block_types = vec![BlockType::Code; 5];
        app_state.labels.insert(
            Location::external_base(Addr(0x00FB)),
            vec![Label {
                name: "zp_ptr".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::ZeroPagePointer,
            }],
        );
        let _ = app_state.perform_analysis();

        let mut view_state = make_view_state();

        // Jump to the final body instruction `$1004` (`RTS`).
        handle_tool_call_internal(
            "r2000_jump_to_address",
            &json!({ "address": 0x1004 }),
            &mut app_state,
            &mut view_state,
        )
        .expect("jump to $1004 should succeed");
        let len_before = app_state.disassembly.len();
        assert_eq!(view_state.cursor_index, len_before - 1);

        // Suppress preamble equate `zpa_FC = $fc`, shrinking `app_state.disassembly`.
        handle_tool_call_internal(
            "r2000_set_symbolic_offset",
            &json!({ "address": 0x00FC, "base": "zp_ptr" }),
            &mut app_state,
            &mut view_state,
        )
        .expect("setting Tier 2 offset should succeed");
        assert!(app_state.disassembly.len() < len_before);

        // Follow-up `r2000_get_disassembly_cursor` and `r2000_read_selected` stay on `$1004`.
        let cur_val = handle_tool_call_internal(
            "r2000_get_disassembly_cursor",
            &json!({}),
            &mut app_state,
            &mut view_state,
        )
        .expect("cursor query after preamble shrink must succeed");
        assert_eq!(cur_val["content"][0]["text"], "$1004");

        let sel_val = handle_tool_call_internal(
            "r2000_read_selected",
            &json!({}),
            &mut app_state,
            &mut view_state,
        )
        .expect("read_selected after preamble shrink must succeed");
        assert!(
            sel_val["content"][0]["text"]
                .as_str()
                .expect("tool content text should be string")
                .contains("$1004")
        );

        // `r2000_undo` and `r2000_redo` also keep the cursor anchored at `$1004`.
        handle_tool_call_internal("r2000_undo", &json!({}), &mut app_state, &mut view_state)
            .expect("undo must succeed");
        let cur_undo = handle_tool_call_internal(
            "r2000_get_disassembly_cursor",
            &json!({}),
            &mut app_state,
            &mut view_state,
        )
        .expect("cursor query after undo must succeed");
        assert_eq!(cur_undo["content"][0]["text"], "$1004");

        handle_tool_call_internal("r2000_redo", &json!({}), &mut app_state, &mut view_state)
            .expect("redo must succeed");
        let cur_redo = handle_tool_call_internal(
            "r2000_get_disassembly_cursor",
            &json!({}),
            &mut app_state,
            &mut view_state,
        )
        .expect("cursor query after redo must succeed");
        assert_eq!(cur_redo["content"][0]["text"], "$1004");
    }

    #[test]
    fn test_batch_execute_rejects_malformed_call_without_partial_mutation() {
        let mut app_state = AppState::new();
        let mut view_state = CoreViewState::default();
        app_state
            .load_binary(Addr(0x1000), vec![0xEA, 0x60])
            .expect("load fixture");

        let res = handle_tool_call_internal(
            "r2000_batch_execute",
            &json!({
                "calls": [
                    {
                        "name": "r2000_set_label_name",
                        "arguments": { "address": 0x1000, "name": "should_not_exist" }
                    },
                    {
                        "arguments": {}
                    }
                ]
            }),
            &mut app_state,
            &mut view_state,
        );
        assert!(res.is_err(), "batch missing 'name' must fail upfront");
        assert!(
            app_state.labels.is_empty(),
            "failed batch validation must leave app_state unmutated"
        );
    }

    #[test]
    fn test_batch_execute_rejects_nested_and_oversized_batches() {
        let mut app_state = AppState::new();
        let mut view_state = CoreViewState::default();
        app_state
            .load_binary(Addr(0x1000), vec![0xEA, 0x60])
            .expect("load fixture");

        let nested_err = handle_tool_call_internal(
            "r2000_batch_execute",
            &json!({
                "calls": [
                    { "name": "r2000_batch_execute", "arguments": { "calls": [] } }
                ]
            }),
            &mut app_state,
            &mut view_state,
        )
        .expect_err("nested r2000_batch_execute must be rejected");
        assert_eq!(nested_err.code, -32602);

        let oversized_calls: Vec<Value> = (0..257)
            .map(|_| json!({ "name": "r2000_get_binary_info", "arguments": {} }))
            .collect();
        let size_err = handle_tool_call_internal(
            "r2000_batch_execute",
            &json!({ "calls": oversized_calls }),
            &mut app_state,
            &mut view_state,
        )
        .expect_err("batch exceeding 256 calls must be rejected");
        assert_eq!(size_err.code, -32602);
    }
}
