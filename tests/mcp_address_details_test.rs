//! Integration tests for the `r2000_get_address_details` MCP tool.

#![allow(clippy::expect_used, clippy::panic)]

#[cfg(test)]
mod tests {
    use regenerator2000_core::Core;
    use regenerator2000_core::mcp::handler::handle_request;
    use regenerator2000_core::mcp::types::{McpError, McpRequest};
    use regenerator2000_core::state::actions::AppAction;
    use regenerator2000_core::state::{
        Addr, AppState, BlockType, Label, LabelKind, LabelType, Location, OffsetRadix,
        SymbolicOffset, SymbolicOffsetBase,
    };
    use regenerator2000_tui::theme::Theme;
    use regenerator2000_tui::ui_state::UIState;
    use serde_json::{Value, json};
    use tokio::sync::oneshot;

    fn call_tool(
        app_state: &mut AppState,
        ui_state: &mut UIState,
        name: &str,
        args: &Value,
    ) -> Value {
        let (tx, _rx) = oneshot::channel();
        let req = McpRequest {
            method: "tools/call".to_string(),
            params: json!({
                "name": name,
                "arguments": args
            }),
            response_sender: tx,
        };

        let response = handle_request(&req, app_state, ui_state);
        if let Some(ref err) = response.error {
            panic!("Tool {name} failed with McpError: {err:?}");
        }
        let result = response.result.expect("Expected result");
        let content = result["content"]
            .as_array()
            .expect("Expected CallToolResult content array");
        let text = content[0]["text"]
            .as_str()
            .expect("Expected tool output text field");
        serde_json::from_str(text).unwrap_or_else(|_| json!(text))
    }

    #[test]
    fn test_block_details() {
        let mut app_state = AppState::default();
        app_state.system_config.default_is_unexplored = false;
        let origin = Addr(0x1000);
        // LDA #$00 (A9 00)
        // STA $D020 (8D 20 D0)
        // JMP $1000 (4C 00 10)
        let data = vec![0xA9, 0x00, 0x8D, 0x20, 0xD0, 0x4C, 0x00, 0x10];
        app_state.load_binary(origin, data).expect("load binary");

        // Add some metadata
        app_state.labels.insert(
            Location::Offset(0),
            vec![Label {
                name: "start".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::UserDefined,
            }],
        );
        app_state.annotations.update(Location::Offset(0), |e| {
            e.user_side_comment = Some("Start of loop".to_string());
        });

        let mut ui_state = UIState::new(Theme::default());

        // Test 1: Code block at $1002 (STA $D020)
        let details = call_tool(
            &mut app_state,
            &mut ui_state,
            "r2000_get_address_details",
            &json!({ "address": 0x1002 }),
        );
        println!(
            "Details 1002: {}",
            serde_json::to_string_pretty(&details).expect("serialize details 1002")
        );

        assert_eq!(details["address"], 0x1002);
        assert_eq!(details["type"], "Code");
        assert_eq!(details["instruction"]["mnemonic"], "STA");
        assert_eq!(details["metadata"]["referenced_address"], 0xD020);

        // Test 2: Code block at $1005 (JMP $1000)
        let details = call_tool(
            &mut app_state,
            &mut ui_state,
            "r2000_get_address_details",
            &json!({ "address": 0x1005 }),
        );
        println!(
            "Details 1005: {}",
            serde_json::to_string_pretty(&details).expect("serialize details 1005")
        );

        assert_eq!(details["address"], 0x1005);
        assert_eq!(details["instruction"]["mnemonic"], "JMP");
        assert_eq!(details["metadata"]["target_address"], 0x1000);

        // Test 3: Metadata at $1000
        let details = call_tool(
            &mut app_state,
            &mut ui_state,
            "r2000_get_address_details",
            &json!({ "address": 0x1000 }),
        );
        println!(
            "Details 1000: {}",
            serde_json::to_string_pretty(&details).expect("serialize details 1000")
        );

        assert_eq!(details["address"], 0x1000);
        assert_eq!(details["instruction"]["mnemonic"], "LDA");

        let labels = details["metadata"]["labels"]
            .as_array()
            .expect("labels should be an array");
        assert!(labels.iter().any(|v| v.as_str() == Some("start")));

        let comments = details["metadata"]["comments"]
            .as_array()
            .expect("comments should be an array");
        assert!(comments.iter().any(|v| {
            v.as_str()
                .expect("comment entry should be string")
                .contains("Start of loop")
        }));

        // Check Incoming Refs (JMP $1000 should create a ref to $1000)
        // AppState::load_binary runs perform_analysis() when settings.auto_analyze is true (the default).
        // Verify incoming cross-references to $1000 (forcing analysis if auto_analyze were disabled).
        if let Some(refs) = details["metadata"]["cross_refs_in"].as_array() {
            assert!(refs.iter().any(|v| v.as_u64() == Some(0x1005)));
            let typed_refs = details["metadata"]["typed_cross_refs_in"]
                .as_array()
                .expect("typed_cross_refs_in should exist when cross_refs_in exists");
            assert!(typed_refs.iter().any(|r| {
                r["from_address"].as_u64() == Some(0x1005)
                    && r["kind"].as_str() == Some("jump")
                    && r["badge"].as_str() == Some("[J]")
            }));
        } else {
            println!("No cross refs generated (expected if analysis didn't run)");
            // Force analysis to verification
            app_state.perform_analysis();
            let details_after = call_tool(
                &mut app_state,
                &mut ui_state,
                "r2000_get_address_details",
                &json!({ "address": 0x1000 }),
            );
            let refs = details_after["metadata"]["cross_refs_in"]
                .as_array()
                .expect("Cross refs should exist after analysis");
            assert!(refs.iter().any(|v| v.as_u64() == Some(0x1005)));
            let typed_refs = details_after["metadata"]["typed_cross_refs_in"]
                .as_array()
                .expect("typed_cross_refs_in should exist after analysis");
            assert!(typed_refs.iter().any(|r| {
                r["from_address"].as_u64() == Some(0x1005)
                    && r["kind"].as_str() == Some("jump")
                    && r["badge"].as_str() == Some("[J]")
            }));
        }
    }

    #[test]
    fn test_address_details_full_64k() {
        let mut app_state = AppState::default();
        app_state.system_config.default_is_unexplored = false;
        let origin = Addr(0x0000);
        let mut data = vec![0u8; 65536];
        // At $0810 (2064):
        // LDA #$1B (A9 1B)
        // STA $D011 (8D 11 D0)
        // LDA #$00 (A9 00)
        // STA $D020 (8D 20 D0)
        // JSR $FFD2 (20 D2 FF)
        // RTS (60)
        data[0x0810..0x081E].copy_from_slice(&[
            0xA9, 0x1B, 0x8D, 0x11, 0xD0, 0xA9, 0x00, 0x8D, 0x20, 0xD0, 0x20, 0xD2, 0xFF, 0x60,
        ]);
        app_state
            .load_binary(origin, data)
            .expect("load 64K binary");

        let mut ui_state = UIState::new(Theme::default());

        let details = call_tool(
            &mut app_state,
            &mut ui_state,
            "r2000_get_address_details",
            &json!({ "address": 2064 }),
        );

        assert_eq!(details["address"], 2064);
        assert_eq!(details["type"], "Code");
        assert_eq!(details["instruction"]["mnemonic"], "LDA");

        // First address ($0000) and last address ($FFFF) should also be valid details
        let details_first = call_tool(
            &mut app_state,
            &mut ui_state,
            "r2000_get_address_details",
            &json!({ "address": 0 }),
        );
        assert_eq!(details_first["address"], 0);

        let details_last = call_tool(
            &mut app_state,
            &mut ui_state,
            "r2000_get_address_details",
            &json!({ "address": 0xFFFF }),
        );
        assert_eq!(details_last["address"], 0xFFFF);
    }

    #[test]
    fn test_address_details_symbolic_offset_roundtrip() {
        let mut app_state = AppState::new();
        app_state.system_config.default_is_unexplored = false;
        let origin = Addr(0x1000);
        // $1000: STA $FC       (85 FC)
        // $1002: LDA $1FFF,X   (BD FF 1F)
        // $1005: RTS           (60)
        let data = vec![0x85, 0xFC, 0xBD, 0xFF, 0x1F, 0x60];
        app_state.load_binary(origin, data).expect("load binary");

        let mut ui_state = UIState::new(Theme::default());

        call_tool(
            &mut app_state,
            &mut ui_state,
            "r2000_set_label_name",
            &json!({ "address": 0x00FB, "name": "zp_ptr" }),
        );
        call_tool(
            &mut app_state,
            &mut ui_state,
            "r2000_set_label_name",
            &json!({ "address": 0x2000, "name": "table_2000" }),
        );

        // Set Tier 2 `address_offset` on external `$00FC` (`zp_ptr + 1`) and Tier 1 `operand_offset`
        // on `$1002` (`table_2000 - 1`).
        call_tool(
            &mut app_state,
            &mut ui_state,
            "r2000_set_symbolic_offset",
            &json!({ "address": 0x00FC, "base": "zp_ptr" }),
        );
        call_tool(
            &mut app_state,
            &mut ui_state,
            "r2000_set_symbolic_offset",
            &json!({ "address": 0x1002, "offset": -1 }),
        );

        let ext_details = call_tool(
            &mut app_state,
            &mut ui_state,
            "r2000_get_address_details",
            &json!({ "address": 0x00FC }),
        );
        assert_eq!(ext_details["address"], 0x00FC);
        assert_eq!(
            ext_details["metadata"]["symbolic_offset"],
            json!({
                "expression": "zp_ptr + 1",
                "base_address": 251,
                "base_hex": "$00FB",
                "offset": 1,
                "radix": "decimal",
                "scope": "address"
            })
        );

        let tier1_details = call_tool(
            &mut app_state,
            &mut ui_state,
            "r2000_get_address_details",
            &json!({ "address": 0x1002 }),
        );
        assert_eq!(tier1_details["instruction"]["operands"], "table_2000 - 1,x");
        assert_eq!(
            tier1_details["metadata"]["symbolic_offset"],
            json!({
                "expression": "table_2000 - 1",
                "base_address": 0x2000,
                "base_hex": "$2000",
                "offset": -1,
                "radix": "decimal",
                "scope": "operand"
            })
        );

        let derived_symbols = call_tool(
            &mut app_state,
            &mut ui_state,
            "r2000_get_symbols",
            &json!({ "kind": "derived" }),
        );
        assert_eq!(
            derived_symbols,
            json!([
                {
                    "address": 252,
                    "name": "zp_ptr + 1",
                    "kind": "Derived",
                    "type": "SymbolicOffset",
                    "base_address": 251,
                    "offset": 1
                }
            ])
        );
    }

    #[test]
    fn test_unreferenced_system_label_derived_symbols_and_address_details() {
        let mut app_state = AppState::new();
        let mut ui_state = UIState::new(Theme::default());
        app_state.set_origin(Addr(0x1000));
        app_state.raw_data = vec![0x60]; // RTS only -> zero XRefs to $FFD2 / $FFD3
        app_state.block_types = vec![BlockType::Code];
        app_state.load_system_assets();
        let _ = app_state.perform_analysis();

        assert!(
            !app_state
                .labels
                .contains_key(&Location::external_base(Addr(0xFFD2)))
        );

        call_tool(
            &mut app_state,
            &mut ui_state,
            "r2000_set_symbolic_offset",
            &json!({ "address": 0xFFD3, "base": "KERNAL_CHROUT", "scope": "address" }),
        );

        let details = call_tool(
            &mut app_state,
            &mut ui_state,
            "r2000_get_address_details",
            &json!({ "address": 0xFFD3 }),
        );
        assert_eq!(
            details["metadata"]["symbolic_offset"]["expression"],
            "KERNAL_CHROUT + 1"
        );

        let derived = call_tool(
            &mut app_state,
            &mut ui_state,
            "r2000_get_symbols",
            &json!({ "kind": "derived", "name": "KERNAL_CHROUT" }),
        );
        assert_eq!(
            derived,
            json!([
                {
                    "address": 0xFFD3,
                    "name": "KERNAL_CHROUT + 1",
                    "kind": "Derived",
                    "type": "SymbolicOffset",
                    "base_address": 0xFFD2,
                    "offset": 1
                }
            ])
        );
    }

    #[test]
    fn test_zero_page_instruction_ignores_out_of_bounds_base_across_mcp_and_navigation() {
        let mut core = Core::new();
        core.state.set_origin(Addr(0x1000));
        core.state.settings.all_labels = true;
        core.state.settings.preserve_long_bytes = true;
        // $1000: B5 FF (LDA $FF,X — 2-byte ZeroPageX), $1002: BD FF 00 (LDA $00FF,X — 3-byte AbsoluteX), $1005: 60 (RTS)
        core.state.raw_data = vec![0xB5, 0xFF, 0xBD, 0xFF, 0x00, 0x60];
        core.state.block_types = vec![BlockType::Code; 6];
        core.state.labels.insert(
            Location::external_base(Addr(0x0100)),
            vec![Label {
                name: "table_0100".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::Field,
            }],
        );
        core.state
            .annotations
            .update(Location::external_base(Addr(0x0100)), |e| {
                e.user_side_comment = Some("Page 1 table".to_string());
            });
        let page1_minus_1 = SymbolicOffset {
            base: SymbolicOffsetBase::Location(Location::external_base(Addr(0x0100))),
            offset: -1,
            radix: OffsetRadix::Decimal,
        };
        // Attach the same `base = $0100` Tier 1 `operand_offset` to both sites (for example,
        // from a stale edit or corrupted project): 2-byte ZP `$1000` must reject `base > $00FF`,
        // while 3-byte AbsoluteX `$1002` honors it across comments, navigation, and MCP details.
        core.state.annotations.update(Location::Offset(0), |e| {
            e.operand_offset = Some(page1_minus_1);
        });
        core.state.annotations.update(Location::Offset(2), |e| {
            e.operand_offset = Some(page1_minus_1);
        });
        let _ = core.state.perform_analysis();
        core.state.disassemble();

        // 1. 2-byte ZP line `$1000` must NOT inherit `$0100`'s side comment or jump to `$0100`.
        let zp_idx = core
            .state
            .disassembly
            .iter()
            .position(|l| l.address == Addr(0x1000) && !l.bytes.is_empty())
            .expect("ZP instruction line at $1000");
        assert!(
            !core.state.disassembly[zp_idx]
                .comment
                .contains("Page 1 table")
        );

        core.view.cursor_index = zp_idx;
        core.apply_action(AppAction::JumpToOperand);
        assert_eq!(
            core.state.disassembly[core.view.cursor_index].external_label_address,
            Some(Addr(0x00FF))
        );

        // 3-byte AbsoluteX line `$1002` DOES inherit `$0100`'s side comment and jump to `$0100`.
        let abs_idx = core
            .state
            .disassembly
            .iter()
            .position(|l| l.address == Addr(0x1002) && !l.bytes.is_empty())
            .expect("AbsoluteX instruction line at $1002");
        assert!(
            core.state.disassembly[abs_idx]
                .comment
                .contains("Page 1 table")
        );
        core.view.cursor_index = abs_idx;
        core.apply_action(AppAction::JumpToOperand);
        assert_eq!(
            core.state.disassembly[core.view.cursor_index].external_label_address,
            Some(Addr(0x0100))
        );

        // 2. `r2000_get_address_details` on `$1000` must NOT expose `table_0100 - 1`, whereas 3-byte `$1002` DOES.
        let mut ui_state = UIState::new(Theme::default());
        let zp_details = call_tool(
            &mut core.state,
            &mut ui_state,
            "r2000_get_address_details",
            &json!({ "address": 0x1000 }),
        );
        assert!(zp_details["metadata"]["symbolic_offset"].is_null());

        let abs_details = call_tool(
            &mut core.state,
            &mut ui_state,
            "r2000_get_address_details",
            &json!({ "address": 0x1002 }),
        );
        assert_eq!(
            abs_details["metadata"]["symbolic_offset"]["expression"],
            "table_0100 - 1"
        );
    }

    fn call_tool_err(
        app_state: &mut AppState,
        ui_state: &mut UIState,
        name: &str,
        args: &Value,
    ) -> McpError {
        let (tx, _rx) = oneshot::channel();
        let req = McpRequest {
            method: "tools/call".to_string(),
            params: json!({
                "name": name,
                "arguments": args
            }),
            response_sender: tx,
        };
        let response = handle_request(&req, app_state, ui_state);
        assert!(
            response.result.is_none(),
            "Expected {name} to fail, got result: {:?}",
            response.result
        );
        response.error.expect("Expected McpError")
    }

    #[test]
    fn test_mcp_new_region_tools_crud_and_pinning() {
        let mut app_state = AppState::default();
        app_state.system_config.default_is_unexplored = false;
        // Base ($0801..$0805): JSR $0334; RTS
        // R1 (file 4..8 -> $0334): LDA #$01; RTS; NOP
        let data = vec![0x20, 0x34, 0x03, 0x60, 0xA9, 0x01, 0x60, 0xEA];
        app_state
            .load_binary(Addr(0x0801), data)
            .expect("load binary");

        let mut ui_state = UIState::new(Theme::default());

        // 1. Create R1 via r2000_set_region
        let created = call_tool(
            &mut app_state,
            &mut ui_state,
            "r2000_set_region",
            &json!({
                "start_offset": 4,
                "end_offset": 8,
                "runtime_origin": 0x0334,
                "name": "IRQ Stub",
                "pre_label": "irq_stub_src",
                "disallow_inward": true,
                "disallow_outward": false
            }),
        );
        assert_eq!(created["status"], "created");
        assert_eq!(created["id"], 1);
        assert_eq!(created["file_start"], 4);
        assert_eq!(created["file_end"], 8);
        assert_eq!(created["physical_start"], 0x0805);
        assert_eq!(created["runtime_origin"], 0x0334);
        assert_eq!(created["name"], "IRQ Stub");
        assert_eq!(created["pre_label"], "irq_stub_src");
        assert_eq!(created["disallow_inward"], true);
        assert_eq!(created["disallow_outward"], false);

        // 2. Update R1 by region_id
        let updated = call_tool(
            &mut app_state,
            &mut ui_state,
            "r2000_set_region",
            &json!({
                "region_id": 1,
                "start_offset": 4,
                "end_offset": 8,
                "runtime_origin": 0x0334,
                "name": "IRQ Updated",
                "pre_label": "irq_stub_src",
                "disallow_inward": false,
                "disallow_outward": false
            }),
        );
        assert_eq!(updated["status"], "updated");
        assert_eq!(updated["id"], 1);
        assert_eq!(updated["name"], "IRQ Updated");
        assert_eq!(updated["disallow_inward"], false);

        // 3. List regions
        let listed = call_tool(
            &mut app_state,
            &mut ui_state,
            "r2000_list_regions",
            &json!({}),
        );
        let regions = listed.as_array().expect("region array");
        assert_eq!(regions.len(), 1);
        assert_eq!(regions[0]["id"], 1);
        assert_eq!(regions[0]["file_start"], 4);
        assert_eq!(regions[0]["file_end"], 8);
        assert_eq!(regions[0]["physical_start"], 0x0805);
        assert_eq!(regions[0]["runtime_origin"], 0x0334);
        assert_eq!(regions[0]["kind"], "relocated");
        assert_eq!(regions[0]["name"], "IRQ Updated");
        assert_eq!(regions[0]["pre_label"], "irq_stub_src");
        assert_eq!(regions[0]["disallow_inward"], false);
        assert_eq!(regions[0]["disallow_outward"], false);

        // 4. Pin JSR $0334 (at $0801) to R1 via r2000_set_target_region
        let pin_res = call_tool(
            &mut app_state,
            &mut ui_state,
            "r2000_set_target_region",
            &json!({ "address": 0x0801, "target_region": 1 }),
        );
        assert!(
            pin_res
                .as_str()
                .expect("pin text")
                .contains("Pinned target region"),
            "Unexpected pin_res: {pin_res:?}"
        );

        let details = call_tool(
            &mut app_state,
            &mut ui_state,
            "r2000_get_address_details",
            &json!({ "address": 0x0801 }),
        );
        assert_eq!(details["metadata"]["target_region"], 1);

        let xrefs = call_tool(
            &mut app_state,
            &mut ui_state,
            "r2000_get_cross_references",
            &json!({ "address": 0x0334, "region_id": 1 }),
        );
        let xref_arr = xrefs.as_array().expect("xrefs array");
        assert!(
            xref_arr.iter().any(|x| x["from_hex"] == "$0801"),
            "Expected pinned xref from $0801 to R1 $0334: {xref_arr:?}"
        );

        // Clear target_region cleanly
        let clear_res = call_tool(
            &mut app_state,
            &mut ui_state,
            "r2000_set_target_region",
            &json!({ "address": 0x0801, "target_region": "clear" }),
        );
        assert!(
            clear_res
                .as_str()
                .expect("clear text")
                .contains("Cleared target region pin"),
            "Unexpected clear_res: {clear_res:?}"
        );
        let details_after_clear = call_tool(
            &mut app_state,
            &mut ui_state,
            "r2000_get_address_details",
            &json!({ "address": 0x0801 }),
        );
        assert!(details_after_clear["metadata"]["target_region"].is_null());

        // Jump cursor inside R1 before removing/undoing to test anchor stability
        call_tool(
            &mut app_state,
            &mut ui_state,
            "r2000_jump_to_address",
            &json!({ "address": 0x0334, "region_id": 1 }),
        );

        // 5. Remove R1, then undo/redo cleanly
        let removed = call_tool(
            &mut app_state,
            &mut ui_state,
            "r2000_remove_region",
            &json!({ "region_id": 1 }),
        );
        assert!(
            removed
                .as_str()
                .expect("remove text")
                .contains("Removed address region R1"),
            "Unexpected removed: {removed:?}"
        );
        let after_remove = call_tool(
            &mut app_state,
            &mut ui_state,
            "r2000_list_regions",
            &json!({}),
        );
        assert_eq!(after_remove.as_array().expect("arr").len(), 0);

        call_tool(&mut app_state, &mut ui_state, "r2000_undo", &json!({}));
        let after_undo = call_tool(
            &mut app_state,
            &mut ui_state,
            "r2000_list_regions",
            &json!({}),
        );
        assert_eq!(after_undo.as_array().expect("arr").len(), 1);
        assert_eq!(
            app_state.disassembly[ui_state.cursor_index].file_offset,
            Some(4),
            "Cursor anchor should restore onto R1 offset 4 after undo"
        );

        call_tool(&mut app_state, &mut ui_state, "r2000_redo", &json!({}));
        let after_redo = call_tool(
            &mut app_state,
            &mut ui_state,
            "r2000_list_regions",
            &json!({}),
        );
        assert_eq!(after_redo.as_array().expect("arr").len(), 0);
    }

    #[test]
    fn test_mcp_ambiguity_policy_returns_invalid_params_with_candidates() {
        let mut app_state = AppState::default();
        app_state.system_config.default_is_unexplored = false;
        // 0..4: Base ($0801..$0805) -> JSR $0334; RTS
        // 4..8: R1 ($0334) -> LDA #$01; RTS; NOP
        // 8..12: R2 ($0334) -> LDA #$02; RTS; NOP
        // 12..16: Base ($080D..$0811) -> LDA #$00; RTS; NOP
        let data = vec![
            0x20, 0x34, 0x03, 0x60, // Base
            0xA9, 0x01, 0x60, 0xEA, // R1
            0xA9, 0x02, 0x60, 0xEA, // R2
            0xA9, 0x00, 0x60, 0xEA, // Base
        ];
        app_state
            .load_binary(Addr(0x0801), data)
            .expect("load binary");
        let mut ui_state = UIState::new(Theme::default());

        call_tool(
            &mut app_state,
            &mut ui_state,
            "r2000_set_region",
            &json!({
                "start_offset": 4,
                "end_offset": 8,
                "runtime_origin": 0x0334,
                "name": "Overlay One",
                "pre_label": "r1_src"
            }),
        );
        call_tool(
            &mut app_state,
            &mut ui_state,
            "r2000_set_region",
            &json!({
                "start_offset": 8,
                "end_offset": 12,
                "runtime_origin": 0x0334,
                "name": "Overlay Two",
                "pre_label": "r2_src"
            }),
        );

        // 1. Bare `address: 0x0334` without `offset` or `region_id` MUST fail with -32602 + candidates.
        let ambiguous_calls = [
            (
                "r2000_set_label_name",
                json!({ "address": 0x0334, "name": "ambig_lbl" }),
            ),
            (
                "r2000_set_comment",
                json!({ "address": 0x0334, "comment": "ambig cmt", "type": "side" }),
            ),
            (
                "r2000_set_data_type",
                json!({ "start_address": 0x0334, "end_address": 0x0335, "data_type": "byte" }),
            ),
            ("r2000_get_address_details", json!({ "address": 0x0334 })),
            ("r2000_jump_to_address", json!({ "address": 0x0334 })),
            ("r2000_disassemble", json!({ "address": 0x0334 })),
            ("r2000_toggle_splitter", json!({ "address": 0x0334 })),
            ("r2000_get_cross_references", json!({ "address": 0x0334 })),
            (
                "r2000_set_target_region",
                json!({ "address": 0x0334, "target_region": 1 }),
            ),
            (
                "r2000_set_symbolic_offset",
                json!({ "address": 0x0334, "target_address": 0x0801 }),
            ),
            (
                "r2000_set_immediate_format",
                json!({ "address": 0x0334, "format": "hex" }),
            ),
            (
                "r2000_apply_enum_usage",
                json!({ "address": 0x0334, "enum_name": "E" }),
            ),
        ];

        for (tool, args) in ambiguous_calls {
            let err = call_tool_err(&mut app_state, &mut ui_state, tool, &args);
            assert_eq!(err.code, -32602, "{tool} expected -32602, got {err:?}");
            assert!(
                err.message.contains("region_id: 1")
                    && err.message.contains("+$0004")
                    && err.message.contains("Overlay One")
                    && err.message.contains("region_id: 2")
                    && err.message.contains("+$0008")
                    && err.message.contains("Overlay Two"),
                "{tool} ambiguity message missing candidate metadata: {}",
                err.message
            );
        }

        // 2. Disambiguate with `region_id: 2` OR `offset: 8` -> mutates/reads strictly R2.
        call_tool(
            &mut app_state,
            &mut ui_state,
            "r2000_jump_to_address",
            &json!({ "address": 0x0334, "region_id": 2 }),
        );
        assert_eq!(
            app_state.disassembly[ui_state.cursor_index].file_offset,
            Some(8)
        );

        call_tool(
            &mut app_state,
            &mut ui_state,
            "r2000_set_label_name",
            &json!({ "address": 0x0334, "region_id": 2, "name": "r2_entry" }),
        );
        // Anchor preservation keeps cursor inside R2 (offset 8)
        assert_eq!(
            app_state.disassembly[ui_state.cursor_index].file_offset,
            Some(8)
        );

        call_tool(
            &mut app_state,
            &mut ui_state,
            "r2000_set_comment",
            &json!({ "offset": 8, "comment": "R2 only comment", "type": "side" }),
        );
        call_tool(
            &mut app_state,
            &mut ui_state,
            "r2000_set_data_type",
            &json!({ "start_offset": 10, "end_offset": 11, "data_type": "byte" }),
        );

        let r2_details = call_tool(
            &mut app_state,
            &mut ui_state,
            "r2000_get_address_details",
            &json!({ "offset": 8 }),
        );
        assert_eq!(r2_details["region_id"], 2);
        assert_eq!(r2_details["offset"], 8);
        assert!(
            r2_details["metadata"]["labels"]
                .as_array()
                .expect("labels")
                .iter()
                .any(|l| l == "r2_entry")
        );

        // R1 (offset 4) must remain completely untouched
        assert!(!app_state.labels.contains_key(&Location::Offset(4)));
        assert!(
            app_state
                .annotations
                .get(Location::Offset(4))
                .and_then(|e| e.user_side_comment.as_ref())
                .is_none()
        );

        // 3. Base Space bare `address` remains 100% backward-compatible.
        call_tool(
            &mut app_state,
            &mut ui_state,
            "r2000_set_label_name",
            &json!({ "address": 0x0801, "name": "base_entry" }),
        );
        let base_details = call_tool(
            &mut app_state,
            &mut ui_state,
            "r2000_get_address_details",
            &json!({ "address": 0x0801 }),
        );
        assert!(base_details["region_id"].is_null());
        assert!(
            base_details["metadata"]["labels"]
                .as_array()
                .expect("labels")
                .iter()
                .any(|l| l == "base_entry")
        );
    }
}
