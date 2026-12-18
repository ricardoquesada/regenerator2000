//! Integration tests for MCP resource endpoints and binary info queries.

#![allow(clippy::expect_used, clippy::panic)]
#[cfg(test)]
mod tests {
    use base64::prelude::{BASE64_STANDARD, Engine};
    use regenerator2000_core::mcp::handler::handle_request;
    use regenerator2000_core::mcp::types::McpRequest;
    use regenerator2000_core::state::{Addr, AppState, BlockType};
    use regenerator2000_tui::theme::Theme;
    use regenerator2000_tui::ui_state::UIState;
    use serde_json::{Value, json};
    use std::fs;
    use tokio::sync::oneshot;

    #[test]
    fn test_binary_main_resource() {
        let mut app_state = AppState::default();
        let origin = Addr(0x0801);
        let data = vec![0x00, 0x01, 0x02, 0x03, 0xFF]; // random bytes
        app_state
            .load_binary(origin, data.clone())
            .expect("load binary");

        let mut ui_state = UIState::new(Theme::default());

        let (tx, _rx) = oneshot::channel(); // Dummy channel
        let req = McpRequest {
            method: "resources/read".to_string(),
            params: json!({ "uri": "binary://main" }),
            response_sender: tx,
        };

        let response = handle_request(&req, &mut app_state, &mut ui_state);

        assert!(
            response.error.is_none(),
            "Response should not have an error"
        );

        let result = response.result.expect("Response should have a result");
        let contents = result
            .get("contents")
            .expect("Should have contents")
            .as_array()
            .expect("Contents should be an array");
        assert_eq!(contents.len(), 1);

        let content = &contents[0];
        assert_eq!(
            content.get("uri").expect("content should have uri"),
            "binary://main"
        );
        assert_eq!(
            content
                .get("mimeType")
                .expect("content should have mimeType"),
            "application/octet-stream"
        );

        let blob_b64 = content
            .get("blob")
            .expect("Should have blob")
            .as_str()
            .expect("Blob should be a string");

        // Decode and verify
        let decoded = BASE64_STANDARD
            .decode(blob_b64)
            .expect("Should decode base64");

        // Check size: 2 header bytes + 5 data bytes = 7 bytes
        assert_eq!(decoded.len(), 2 + data.len());

        // Check header (Little Endian 0x0801)
        assert_eq!(decoded[0], 0x01);
        assert_eq!(decoded[1], 0x08);

        // Check data
        assert_eq!(&decoded[2..], &data[..]);
    }

    #[test]
    fn test_get_binary_info() {
        let mut app_state = AppState::default();
        let origin = Addr(0x1000);
        let data = vec![0xEA; 100]; // 100 NOPs -> very low entropy
        app_state.load_binary(origin, data).expect("load binary");

        let mut ui_state = UIState::new(Theme::default());

        let (tx, _rx) = oneshot::channel(); // Dummy channel
        let req = McpRequest {
            method: "tools/call".to_string(),
            params: json!({
                "name": "r2000_get_binary_info",
                "arguments": {}
            }),
            response_sender: tx,
        };

        let response = handle_request(&req, &mut app_state, &mut ui_state);

        assert!(response.error.is_none());

        let result = response.result.expect("Response should have a result");
        let content_arr = result
            .get("content")
            .expect("Should have content")
            .as_array()
            .expect("Content should be an array");
        assert_eq!(content_arr.len(), 1);

        let text_val = content_arr[0]
            .get("text")
            .expect("Should have text field")
            .as_str()
            .expect("text should be string");

        let info: Value = serde_json::from_str(text_val).expect("parse binary info JSON");
        assert_eq!(info.get("origin").expect("origin field"), 0x1000);
        assert_eq!(info.get("size").expect("size field"), 100);
        let entropy_val = info
            .get("entropy")
            .and_then(Value::as_f64)
            .expect("entropy should be numeric");
        assert_eq!(entropy_val, 0.0); // 100 identical NOPs has exactly 0 entropy
    }

    #[test]
    fn test_unpack_binary_disassembles_and_labels_entry_point() {
        let mut app_state = AppState::default();
        let prg_data =
            fs::read("tests/6502/c64_moving_tubes_lxt.dali.prg").expect("read Dali PRG fixture");
        let load_addr = u16::from_le_bytes([prg_data[0], prg_data[1]]);
        let raw_data = prg_data[2..].to_vec();
        app_state
            .load_binary(Addr(load_addr), raw_data)
            .expect("load Dali binary");

        let mut ui_state = UIState::new(Theme::default());
        let (tx, _rx) = oneshot::channel();
        let req = McpRequest {
            method: "tools/call".to_string(),
            params: json!({
                "name": "r2000_unpack_binary",
                "arguments": {}
            }),
            response_sender: tx,
        };

        let response = handle_request(&req, &mut app_state, &mut ui_state);
        assert!(response.result.is_some(), "Response should have a result");
        assert!(
            response.error.is_none(),
            "Response should not have an error"
        );

        // The unpacked entry point is 0x2E00 (defined in test_unpack_lxt_compressed)
        let entry_addr = Addr(0x2E00);

        // Verify the entry point is labeled as "start"
        let label = app_state
            .labels
            .get(&app_state.addr_to_location_fallback(entry_addr))
            .expect("Entry point should have a label");
        let label_name = &label[0].name;
        assert_eq!(label_name, "start", "Entry point label should be 'start'");

        // The block type at entry_point should be Code
        let entry_offset = (entry_addr.0 - app_state.origin().0) as usize;
        let block_type = app_state.block_types[entry_offset];
        assert_eq!(
            block_type,
            BlockType::Code,
            "Block at entry point should be Code"
        );

        // Verify the disassembly cursor was moved to the entry point
        let cursor_line = &app_state.disassembly[ui_state.cursor_index];
        assert_eq!(
            cursor_line.address, entry_addr,
            "Cursor address should match entry_addr"
        );
    }

    #[test]
    fn test_mcp_resources_include_relocated_and_non_addressable_lines() {
        let mut app_state = AppState::default();
        app_state.system_config.default_is_unexplored = false;
        // Base ($0801..$0805): JSR $0334; RTS
        // R1 (file 4..7 -> $0334): LDA #$01; RTS
        // R2 (file 7..11 -> NonAddressable): 4 raw bytes
        let data = vec![
            0x20, 0x34, 0x03, 0x60, // Base: JSR $0334; RTS
            0xA9, 0x01, 0x60, // R1 ($0334): LDA #$01; RTS
            0x41, 0x42, 0x43, 0x44, // NonAddressable trailer
        ];
        app_state
            .load_binary(Addr(0x0801), data)
            .expect("load binary");

        let mut ui_state = UIState::new(Theme::default());

        // Create R1 (relocated to $0334, below origin $0801) and R2 (non-addressable)
        let call_mcp = |state: &mut AppState, ui: &mut UIState, method: &str, params| {
            let (tx, _rx) = oneshot::channel();
            let req = McpRequest {
                method: method.to_string(),
                params,
                response_sender: tx,
            };
            handle_request(&req, state, ui)
        };

        let r1_resp = call_mcp(
            &mut app_state,
            &mut ui_state,
            "tools/call",
            json!({
                "name": "r2000_set_region",
                "arguments": {
                    "start_offset": 4,
                    "end_offset": 7,
                    "runtime_origin": 0x0334,
                    "name": "Low Stub",
                    "pre_label": "low_stub_src"
                }
            }),
        );
        assert!(
            r1_resp.error.is_none(),
            "set R1 failed: {:?}",
            r1_resp.error
        );

        let r2_resp = call_mcp(
            &mut app_state,
            &mut ui_state,
            "tools/call",
            json!({
                "name": "r2000_set_region",
                "arguments": {
                    "start_offset": 7,
                    "end_offset": 11,
                    "kind": "non_addressable",
                    "name": "Trailer"
                }
            }),
        );
        assert!(
            r2_resp.error.is_none(),
            "set R2 failed: {:?}",
            r2_resp.error
        );

        // Read disassembly://current resource
        let disasm_resp = call_mcp(
            &mut app_state,
            &mut ui_state,
            "resources/read",
            json!({ "uri": "disassembly://current" }),
        );
        assert!(
            disasm_resp.error.is_none(),
            "disassembly://current failed: {:?}",
            disasm_resp.error
        );
        let disasm_text = disasm_resp.result.expect("result")["contents"][0]["text"]
            .as_str()
            .expect("text")
            .to_string();

        assert!(
            disasm_text.contains("$0801"),
            "Expected Base $0801 in disassembly://current:\n{disasm_text}"
        );
        assert!(
            disasm_text.contains("$0334"),
            "Expected relocated $0334 (< origin $0801) in disassembly://current:\n{disasm_text}"
        );
        assert!(
            disasm_text.contains("----"),
            "Expected NonAddressable ---- marker in disassembly://current:\n{disasm_text}"
        );
        assert!(
            disasm_text.contains("41") && disasm_text.contains("44"),
            "Expected NonAddressable bytes in disassembly://current:\n{disasm_text}"
        );

        // Read hexdump://current resource
        let hex_resp = call_mcp(
            &mut app_state,
            &mut ui_state,
            "resources/read",
            json!({ "uri": "hexdump://current" }),
        );
        assert!(
            hex_resp.error.is_none(),
            "hexdump://current failed: {:?}",
            hex_resp.error
        );
        let hex_text = hex_resp.result.expect("result")["contents"][0]["text"]
            .as_str()
            .expect("text")
            .to_string();

        assert!(
            hex_text.contains("$0801:"),
            "Expected Base $0801: in hexdump://current:\n{hex_text}"
        );
        assert!(
            hex_text.contains("A9 01 60") && hex_text.contains("41 42 43 44"),
            "Expected R1 + NonAddressable bytes in hexdump://current:\n{hex_text}"
        );
    }
}
