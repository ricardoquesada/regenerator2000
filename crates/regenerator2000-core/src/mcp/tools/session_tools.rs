//! MCP tool handlers for 6502 binary unpacking, project saving, and undo/redo operations.
//!
//! This module defines schemas and execution handlers that unpack compressed 6502 binaries,
//! save `.regen2000proj` project files, and step backward or forward through the undo stack.

use crate::mcp::tools::common::{
    make_mcp_error, parse_optional_address_arg, parse_optional_u64_arg,
};
use crate::mcp::types::McpError;
use crate::navigation;
#[cfg(test)]
use crate::state::Addr;
#[cfg(test)]
use crate::state::LabelLocality;
use crate::state::{AppState, GlobalConfigUpdate};
use crate::view_state::CoreViewState;
use regenerator2000_unpacker::{TargetMachine, UnpackConfig};
use serde_json::{Value, json};
use std::mem;
#[cfg(test)]
use std::path::Path;

/// Upper bound on instruction steps an MCP caller may request in a single unpack call.
const MAX_MCP_UNPACK_INSTRUCTIONS: u64 = 100_000_000;

/// Returns JSON schemas for session, project, and undo/redo tools.
#[must_use]
pub fn tool_schemas() -> Vec<Value> {
    vec![
        json!({
            "name": "r2000_unpack_binary",
            "description": "Run dynamic 6502 unpacking analysis on the loaded binary payload.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "entry_point": { "type": ["integer", "string"], "description": "Optional forced entry point address (hex string or integer)." },
                    "return_address": { "type": ["integer", "string"], "description": "Optional forced return address (hex string or integer)." },
                    "depacker_address": { "type": ["integer", "string"], "description": "Optional forced depacker address (hex string or integer)." },
                    "max_instructions": { "type": "integer", "description": "Maximum instructions to emulate." }
                }
            }
        }),
        json!({
            "name": "r2000_save_project",
            "description": "Save the current project state to the active .regen2000proj file.",
            "inputSchema": { "type": "object", "properties": {} }
        }),
        json!({
            "name": "r2000_undo",
            "description": "Undo the latest operation.",
            "inputSchema": { "type": "object", "properties": {} }
        }),
        json!({
            "name": "r2000_redo",
            "description": "Redo the latest undone operation.",
            "inputSchema": { "type": "object", "properties": {} }
        }),
    ]
}

/// Dispatches session, project save, and undo/redo tool calls by `name`.
///
/// Returns `Some(Ok(value))` on success, `Some(Err(McpError))` on failure, or `None`
/// if `name` does not match a session tool.
pub fn handle_call(
    name: &str,
    args: &Value,
    app_state: &mut AppState,
    view_state: &mut CoreViewState,
) -> Option<Result<Value, McpError>> {
    match name {
        "r2000_unpack_binary" => Some(unpack_binary_impl(app_state, view_state, args)),
        "r2000_save_project" => Some(save_project_impl(app_state, view_state)),
        "r2000_undo" => Some(Ok(undo_impl(app_state))),
        "r2000_redo" => Some(Ok(redo_impl(app_state))),
        _ => None,
    }
}

/// Builds an [`UnpackConfig`] from `app_state` and MCP `args`, clamping `max_instructions`
/// to [`MAX_MCP_UNPACK_INSTRUCTIONS`].
fn build_unpack_config(app_state: &AppState, args: &Value) -> Result<UnpackConfig, McpError> {
    let mut config = UnpackConfig {
        target_machine: Some(TargetMachine::from(&app_state.settings.system)),
        forced_entry: parse_optional_address_arg(args, "entry_point")?.map(|a| a.0),
        forced_ret_addr: parse_optional_address_arg(args, "return_address")?.map(|a| a.0),
        forced_dep_addr: parse_optional_address_arg(args, "depacker_address")?.map(|a| a.0),
        ..UnpackConfig::default()
    };

    if let Some(max_inst) = parse_optional_u64_arg(args, "max_instructions")? {
        config.max_instructions = max_inst.min(MAX_MCP_UNPACK_INSTRUCTIONS);
    }

    Ok(config)
}

/// Runs dynamic 6502 unpacking emulation and loads the unpacked image into `app_state`.
///
/// # Errors
///
/// Returns [`McpError`] if an optional address parameter is invalid or if unpacking fails.
fn unpack_binary_impl(
    app_state: &mut AppState,
    view_state: &mut CoreViewState,
    args: &Value,
) -> Result<Value, McpError> {
    let config = build_unpack_config(app_state, args)?;

    let result =
        regenerator2000_unpacker::unpack(&app_state.raw_data, app_state.origin().0, &config, None)
            .map_err(|e| make_mcp_error(-32603, format!("Unpack failed: {e}")))?;

    let outcome = app_state.apply_unpack_result(&result);
    view_state.reset_for_new_binary();
    navigation::perform_jump_to_address_no_history(app_state, view_state, outcome.entry_point);

    Ok(json!({
        "content": [{
            "type": "text",
            "text": outcome.summary
        }]
    }))
}

/// Saves the active project state to its `.regen2000proj` file on disk.
///
/// # Errors
///
/// Returns [`McpError`] if `app_state.project_path` is `None` or if writing to disk fails.
fn save_project_impl(
    app_state: &mut AppState,
    view_state: &CoreViewState,
) -> Result<Value, McpError> {
    if app_state.project_path.is_none() {
        return Err(make_mcp_error(
            -32603,
            "No active project path. Project must be loaded from or saved to a .regen2000proj file before it can be saved.",
        ));
    }

    let ctx = navigation::create_save_context(app_state, view_state);
    let outcome = app_state
        .save_project(ctx, GlobalConfigUpdate::Update)
        .map_err(|e| make_mcp_error(-32603, format!("Failed to save project: {e}")))?;

    let path_str = app_state
        .project_path
        .as_ref()
        .map_or_else(|| "<unknown>".to_string(), |p| p.display().to_string());

    let message = if let Some(backup) = &outcome.backup {
        format!(
            "Project saved to {path_str} (v{} backup saved to {})",
            backup.version,
            backup.path.display()
        )
    } else {
        format!("Project saved to {path_str}")
    };

    Ok(json!({
        "content": [{
            "type": "text",
            "text": message
        }]
    }))
}

/// Executes one undo step on `app_state.undo_stack`.
#[must_use]
fn undo_impl(app_state: &mut AppState) -> Value {
    let mut stack = mem::take(&mut app_state.undo_stack);
    let msg_opt = stack.undo(app_state);
    app_state.undo_stack = stack;

    let text = msg_opt.map_or_else(
        || "Nothing to undo".to_string(),
        |msg| format!("Undo: {msg}"),
    );
    json!({ "content": [{ "type": "text", "text": text }] })
}

/// Executes one redo step on `app_state.undo_stack`.
#[must_use]
fn redo_impl(app_state: &mut AppState) -> Value {
    let mut stack = mem::take(&mut app_state.undo_stack);
    let msg_opt = stack.redo(app_state);
    app_state.undo_stack = stack;

    let text = msg_opt.map_or_else(
        || "Nothing to redo".to_string(),
        |msg| format!("Redo: {msg}"),
    );
    json!({ "content": [{ "type": "text", "text": text }] })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::tools::common::{make_app_state, make_view_state};

    #[test]
    fn test_r2000_undo_redo_via_mcp() {
        let mut app_state = make_app_state(0x1000, 256);
        let mut view_state = make_view_state();

        assert!(!app_state.undo_stack.can_undo());

        let cmd = app_state
            .create_set_user_label_command(Addr(0x1000), "test_lbl", LabelLocality::Global)
            .expect("valid user label command should construct");
        cmd.apply(&mut app_state);
        app_state.push_command(cmd);

        assert!(app_state.undo_stack.can_undo());

        let undo_res = handle_call("r2000_undo", &json!({}), &mut app_state, &mut view_state)
            .expect("Handler should match r2000_undo")
            .expect("Undo should succeed");
        assert!(
            undo_res["content"][0]["text"]
                .as_str()
                .expect("undo response text should be string")
                .contains("Undo:")
        );
        assert!(!app_state.undo_stack.can_undo());
        assert!(app_state.undo_stack.can_redo());

        let redo_res = handle_call("r2000_redo", &json!({}), &mut app_state, &mut view_state)
            .expect("Handler should match r2000_redo")
            .expect("Redo should succeed");
        assert!(
            redo_res["content"][0]["text"]
                .as_str()
                .expect("redo response text should be string")
                .contains("Redo:")
        );
        assert!(app_state.undo_stack.can_undo());
    }

    #[test]
    fn mcp_unpack_binary_summary_contains_provenance() {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/6502/c64_FppScroller.byte_boozer2.prg");
        let mut app_state = AppState::new();
        app_state.load_file(&fixture).expect("fixture should load");
        let mut view_state = make_view_state();

        let res = handle_call(
            "r2000_unpack_binary",
            &json!({}),
            &mut app_state,
            &mut view_state,
        )
        .expect("handler should match r2000_unpack_binary")
        .expect("unpack should succeed");

        let text = res["content"][0]["text"]
            .as_str()
            .expect("response text must be a string");
        assert!(text.contains("ByteBoozer"), "missing packer: {text}");
        assert!(text.contains("exit="), "missing exit reason: {text}");
        assert!(text.contains("start="), "missing start provenance: {text}");
        assert!(text.contains("end="), "missing end provenance: {text}");
        assert!(text.contains("entry="), "missing entry provenance: {text}");
    }

    #[test]
    fn mcp_unpack_binary_error_mapping_unchanged() {
        let mut app_state = AppState::new();
        let mut view_state = make_view_state();

        let err = handle_call(
            "r2000_unpack_binary",
            &json!({}),
            &mut app_state,
            &mut view_state,
        )
        .expect("handler should match r2000_unpack_binary")
        .expect_err("empty binary must fail to unpack");

        assert_eq!(err.code, -32603);
        assert!(
            err.message.starts_with("Unpack failed:"),
            "unexpected error message: {}",
            err.message
        );
    }

    #[test]
    fn mcp_save_project_reports_v1_backup_path() {
        use crate::state::encode_raw_data_to_base64;
        use std::env;
        use std::fs;
        use std::process;

        let dir = env::temp_dir().join(format!("r2000_mcp_backup_test_{}", process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp test dir");
        let project_path = dir.join("legacy.regen2000proj");
        let raw_base64 = encode_raw_data_to_base64(&[0xEA]).expect("encode NOP");
        let v1_json = format!(
            "{{\"version\": 1, \"origin\": 4096, \"raw_data_base64\": \"{raw_base64}\", \"blocks\": [{{\"start\":0,\"end\":0,\"type_\":\"Code\"}}]}}"
        );
        fs::write(&project_path, &v1_json).expect("write v1 project");

        let mut app_state = AppState::new();
        app_state
            .load_project(&project_path)
            .expect("load v1 project");
        let mut view_state = make_view_state();

        let res = handle_call(
            "r2000_save_project",
            &json!({}),
            &mut app_state,
            &mut view_state,
        )
        .expect("handler should match r2000_save_project")
        .expect("save should succeed");

        let text = res["content"][0]["text"]
            .as_str()
            .expect("response text must be a string");
        let expected_backup = dir.join("legacy.regen2000proj.v1.bak");
        assert!(
            text.contains("v1 backup saved to")
                && text.contains(&expected_backup.display().to_string()),
            "MCP save response must report v1 backup path: {text}"
        );
        assert_eq!(
            fs::read_to_string(&expected_backup).expect("read backup file"),
            v1_json
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn mcp_unpack_config_uses_selected_target_machine_and_clamps_max_instructions() {
        use crate::state::System;

        let mut app_state = AppState::new();
        app_state.settings.system = System::Vic20;

        let config = build_unpack_config(&app_state, &json!({ "max_instructions": u64::MAX }))
            .expect("build_unpack_config should succeed");
        assert_eq!(config.target_machine, Some(TargetMachine::Vic20));
        assert!(
            config.max_instructions <= MAX_MCP_UNPACK_INSTRUCTIONS,
            "max_instructions must be capped to {MAX_MCP_UNPACK_INSTRUCTIONS}, got {}",
            config.max_instructions
        );
        assert_eq!(config.max_instructions, MAX_MCP_UNPACK_INSTRUCTIONS);

        // Wrong-typed or negative max_instructions must be rejected with -32602.
        let neg_err = build_unpack_config(&app_state, &json!({ "max_instructions": -1 }))
            .expect_err("negative max_instructions must fail");
        assert_eq!(neg_err.code, -32602);

        let str_err = build_unpack_config(&app_state, &json!({ "max_instructions": "1000" }))
            .expect_err("string max_instructions must fail");
        assert_eq!(str_err.code, -32602);
    }

    #[test]
    fn mcp_unpack_binary_clears_stale_selections_and_navigation_history() {
        use crate::view_state::{ActivePane, NavigationTarget};

        let mut app_state = AppState::new();
        // Minimal BASIC header (`10 SYS 2061`) followed by `LDA #$60; STA $0900; JMP $FFD5`.
        let prg = vec![
            0x0B, 0x08, 0x0A, 0x00, 0x9E, b'2', b'0', b'6', b'1', 0x00, 0x00, 0x00, 0xA9, 0x60,
            0x8D, 0x00, 0x09, 0x4C, 0xD5, 0xFF,
        ];
        app_state
            .load_binary(Addr(0x0801), prg)
            .expect("load packed fixture");

        let mut view_state = CoreViewState::new();
        view_state.is_visual_mode = true;
        view_state.selection_start = Some(999);
        view_state.hex_cursor_index = 42;
        view_state.blocks_selected_index = Some(5);
        view_state
            .navigation_history
            .push((ActivePane::Disassembly, NavigationTarget::Address(0x0801)));

        unpack_binary_impl(&mut app_state, &mut view_state, &json!({}))
            .expect("unpack should succeed");

        assert!(!view_state.has_any_selection());
        assert!(view_state.navigation_history.is_empty());
        assert_eq!(view_state.hex_cursor_index, 0);
        assert_eq!(view_state.blocks_selected_index, None);
    }
}
