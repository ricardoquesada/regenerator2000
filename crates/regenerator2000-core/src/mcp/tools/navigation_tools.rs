//! MCP tool handlers for navigation and disassembly cursor queries.
//!
//! This module defines schemas and execution handlers that read the active disassembly
//! cursor address and jump the cursor to a target address.

use crate::disassembler::DisassemblyLineKind;
use crate::mcp::tools::common::{
    ExternalPolicy, OffsetKeyName, make_mcp_error, resolve_mcp_location,
};
use crate::mcp::types::McpError;
use crate::navigation;
#[cfg(test)]
use crate::state::{AddressRegion, BlockType, Label, LabelKind, LabelType, RegionId};
use crate::state::{AppState, ExternalSpace, Location, RegionKind};
use crate::view_state::CoreViewState;
use serde_json::{Value, json};

/// Returns JSON schemas for navigation and cursor tools.
#[must_use]
pub fn tool_schemas() -> Vec<Value> {
    vec![
        json!({
            "name": "r2000_get_disassembly_cursor",
            "description": "Return the memory address (and offset/region when inside an address region) of the current cursor position in the disassembly view.",
            "inputSchema": { "type": "object", "properties": {} }
        }),
        json!({
            "name": "r2000_jump_to_address",
            "description": "Move the disassembly cursor to a specific memory address or byte offset, scroll the view to make it visible, and record the previous position in the navigation history. Provide 'address' (with optional 'region_id') or 'offset'.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "address": { "type": "integer", "description": "The target 6502 address to jump to (decimal)." },
                    "offset": { "type": "integer", "description": "Optional 0-based byte offset in raw_data to disambiguate overlays or jump into non-addressable regions." },
                    "region_id": { "type": "integer", "description": "Optional address region ID (>= 1) to disambiguate overlaid addresses." }
                }
            }
        }),
    ]
}

/// Dispatches navigation tool calls by `name`.
///
/// Returns `Some(Ok(value))` on success, `Some(Err(McpError))` on failure, or `None`
/// if `name` does not match a navigation tool.
pub fn handle_call(
    name: &str,
    args: &Value,
    app_state: &mut AppState,
    view_state: &mut CoreViewState,
) -> Option<Result<Value, McpError>> {
    match name {
        "r2000_get_disassembly_cursor" => Some(get_disassembly_cursor_impl(app_state, view_state)),
        "r2000_jump_to_address" => Some(jump_to_address_impl(app_state, view_state, args)),
        _ => None,
    }
}

/// Returns the 6502 address (plus offset/region when inside an explicit region) at the active
/// disassembly cursor and sub-cursor indices.
fn get_disassembly_cursor_impl(
    app_state: &AppState,
    view_state: &CoreViewState,
) -> Result<Value, McpError> {
    let idx = view_state.cursor_index;
    let line = app_state
        .disassembly
        .get(idx)
        .ok_or_else(|| make_mcp_error(-32602, "Cursor out of bounds"))?;
    let address = line.address_at_sub_index(app_state, view_state.sub_cursor_index);
    let is_pre_label = matches!(line.kind, DisassemblyLineKind::PreLabel(_));
    let is_non_addr_region = !is_pre_label
        && line.region_id.is_some_and(|rid| {
            matches!(
                app_state.address_map.region_by_id(rid),
                Some(r) if r.kind == RegionKind::NonAddressable
            )
        });
    let text = if (!is_pre_label && app_state.is_line_non_addressable(line)) || is_non_addr_region {
        let rid = line.region_id.map_or(0, |r| r.0);
        match line.file_offset {
            Some(off) => format!("NonAddressable (offset +${off:04X}, R{rid})"),
            None => format!("NonAddressable (R{rid})"),
        }
    } else if let Some(rid) = line.region_id {
        if let Some(base_off) = line.file_offset {
            let delta = usize::from(address.0.wrapping_sub(line.address.0));
            let byte_off = if !line.bytes.is_empty() && delta < line.bytes.len() {
                base_off + delta
            } else {
                base_off
            };
            format!("${address:04X} (offset +${byte_off:04X}, R{})", rid.0)
        } else {
            format!("${address:04X} (R{})", rid.0)
        }
    } else {
        format!("${address:04X}")
    };

    Ok(json!({
        "content": [{
            "type": "text",
            "text": text
        }]
    }))
}

/// Moves the disassembly cursor to the target address or byte offset in `args`.
fn jump_to_address_impl(
    app_state: &mut AppState,
    view_state: &mut CoreViewState,
    args: &Value,
) -> Result<Value, McpError> {
    let resolved = resolve_mcp_location(
        app_state,
        args,
        OffsetKeyName::Offset,
        ExternalPolicy::Allow,
    )?;

    if let Location::External {
        addr,
        space: ExternalSpace::Base,
    } = resolved.location
        && let Some(region) = app_state.find_active_pre_label_region(addr)
    {
        let rid = region.id;
        let pre_loc = Location::PreLabel(rid);
        if navigation::resolve_jump_content_line_index_at_location(app_state, pre_loc).is_some() {
            navigation::perform_jump_to_location(app_state, view_state, pre_loc);
            return Ok(json!({
                "content": [{
                    "type": "text",
                    "text": format!("Jumped to ${addr:04X} (PreLabel R{})", rid.0)
                }]
            }));
        }
    }

    if navigation::resolve_jump_content_line_index_at_location(app_state, resolved.location)
        .is_none()
    {
        let target_desc = resolved.display_label();
        return Err(make_mcp_error(
            -32602,
            format!("Address {target_desc} not found in disassembly (might be hidden or invalid)"),
        ));
    }

    navigation::perform_jump_to_location(app_state, view_state, resolved.location);
    let msg = format!("Jumped to {}", resolved.display_label());
    Ok(json!({
        "content": [{
            "type": "text",
            "text": msg
        }]
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disassembler::DisassemblyLineKind;
    use crate::mcp::tools::common::{make_app_state, make_view_state};
    use crate::state::Addr;

    #[test]
    fn test_r2000_get_disassembly_cursor_initial() {
        let mut app_state = make_app_state(0x1000, 256);
        let mut view_state = make_view_state();
        view_state.cursor_index = 0;

        let res = handle_call(
            "r2000_get_disassembly_cursor",
            &json!({}),
            &mut app_state,
            &mut view_state,
        )
        .expect("Handler should match tool name")
        .expect("Should return success");

        let text = res["content"][0]["text"]
            .as_str()
            .expect("Text field present");
        assert_eq!(text, "$1000");
    }

    #[test]
    fn test_r2000_jump_to_address() {
        let mut app_state = make_app_state(0x1000, 256);
        let mut view_state = make_view_state();

        let res = handle_call(
            "r2000_jump_to_address",
            &json!({ "address": 0x1010 }),
            &mut app_state,
            &mut view_state,
        )
        .expect("Handler should match tool name")
        .expect("Should return success");

        let text = res["content"][0]["text"]
            .as_str()
            .expect("Text field present");
        assert_eq!(text, "Jumped to $1010");
        assert_eq!(view_state.cursor_index, 16);
    }

    #[test]
    fn test_r2000_jump_to_mid_instruction_and_external_equate_updates_cursor_address() {
        let mut app_state = make_app_state(0x1000, 16);
        app_state.settings.all_labels = true;
        // JSR $FFD2 at $1000..$1002 creates an external equate for $FFD2 and spans $1000..=$1002.
        app_state.raw_data[0..3].copy_from_slice(&[0x20, 0xD2, 0xFF]);
        app_state.block_types[0..3].fill(BlockType::Code);
        app_state.labels.insert(
            Location::Offset(1),
            vec![Label {
                name: "mid_label".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::UserDefined,
            }],
        );
        app_state.perform_analysis();

        let mut view_state = make_view_state();
        handle_call(
            "r2000_jump_to_address",
            &json!({ "address": "$1001" }),
            &mut app_state,
            &mut view_state,
        )
        .expect("Handler should match")
        .expect("Jump to mid-instruction label should succeed");

        // The instruction line starts at $1000, while sub_cursor_index points to $1001.
        assert_eq!(
            app_state.disassembly[view_state.cursor_index].address,
            Addr(0x1000)
        );
        let cursor_res = handle_call(
            "r2000_get_disassembly_cursor",
            &json!({}),
            &mut app_state,
            &mut view_state,
        )
        .expect("Handler should match")
        .expect("Cursor query should succeed");
        assert_eq!(cursor_res["content"][0]["text"], "$1001");

        handle_call(
            "r2000_jump_to_address",
            &json!({ "address": "$FFD2" }),
            &mut app_state,
            &mut view_state,
        )
        .expect("Handler should match")
        .expect("Jump to external equate should succeed");

        let ext_cursor_res = handle_call(
            "r2000_get_disassembly_cursor",
            &json!({}),
            &mut app_state,
            &mut view_state,
        )
        .expect("Handler should match")
        .expect("Cursor query should succeed");
        assert_eq!(ext_cursor_res["content"][0]["text"], "$FFD2");
        assert_eq!(
            app_state.disassembly[view_state.cursor_index].external_label_address,
            Some(Addr(0xFFD2))
        );
    }

    #[test]
    fn test_r2000_get_disassembly_cursor_out_of_bounds() {
        let mut app_state = make_app_state(0x1000, 256);
        let mut view_state = make_view_state();
        view_state.cursor_index = 99999;

        let err = handle_call(
            "r2000_get_disassembly_cursor",
            &json!({}),
            &mut app_state,
            &mut view_state,
        )
        .expect("Handler should match tool name")
        .expect_err("Should return error for out of bounds cursor");

        assert_eq!(err.code, -32602);
        assert!(err.message.contains("Cursor out of bounds"));
    }

    #[test]
    fn test_r2000_jump_to_address_invalid() {
        use crate::state::{BlockType, EnumDefinition};
        use std::collections::BTreeMap;

        let mut app_state = make_app_state(0x1000, 256);
        let mut view_state = make_view_state();

        let err = handle_call(
            "r2000_jump_to_address",
            &json!({ "address": 0x9999 }),
            &mut app_state,
            &mut view_state,
        )
        .expect("Handler should match tool name")
        .expect_err("Should return error for invalid jump address");

        assert_eq!(err.code, -32602);
        assert!(err.message.contains("not found in disassembly"));

        // Below-origin unmapped address ($0400 at origin $1000) must return -32602 without moving cursor or pushing history.
        view_state.cursor_index = 5;
        let below_err = handle_call(
            "r2000_jump_to_address",
            &json!({ "address": 0x0400 }),
            &mut app_state,
            &mut view_state,
        )
        .expect("Handler should match tool name")
        .expect_err("Should return error for below-origin unmapped address");

        assert_eq!(below_err.code, -32602);
        assert_eq!(view_state.cursor_index, 5);
        assert!(view_state.navigation_history.is_empty());

        // Unmapped $0000 with active `; ENUMS` preamble rows at $0000 must also return -32602 without moving cursor.
        let mut variants = BTreeMap::new();
        variants.insert(0, "BLACK".to_string());
        app_state.enums.insert(
            "Colors".to_string(),
            EnumDefinition {
                name: "Colors".to_string(),
                description: None,
                variants,
                source_file: None,
            },
        );
        app_state.raw_data[0..2].copy_from_slice(&[0xA9, 0x00]);
        app_state.block_types[0..2].fill(BlockType::Code);
        app_state.annotations.update(Location::Offset(0), |e| {
            e.enum_usage = Some("Colors".to_string());
        });
        app_state.settings.all_labels = true;
        app_state.disassemble();

        view_state.cursor_index = 5;
        let zero_err = handle_call(
            "r2000_jump_to_address",
            &json!({ "address": "$0000" }),
            &mut app_state,
            &mut view_state,
        )
        .expect("Handler should match tool name")
        .expect_err("Should return error for unmapped $0000 even with enum preamble");

        assert_eq!(zero_err.code, -32602);
        assert_eq!(view_state.cursor_index, 5);
        assert!(view_state.navigation_history.is_empty());
    }

    #[test]
    fn test_get_disassembly_cursor_formats_non_addressable_banner_without_bogus_offset() {
        let mut app_state = make_app_state(0x0800, 16);
        app_state
            .create_add_region_command(AddressRegion {
                id: RegionId(1),
                file_start: 8,
                file_end: 16,
                kind: RegionKind::NonAddressable,
                name: Some("blob".to_string()),
                pre_label: None,
                disallow_inward: false,
                disallow_outward: false,
            })
            .expect("add NonAddressable R1")
            .apply(&mut app_state);
        app_state.disassemble();

        let banner_idx = app_state
            .disassembly
            .iter()
            .position(|l| {
                l.region_id == Some(RegionId(1))
                    && matches!(l.kind, DisassemblyLineKind::HeaderComment)
            })
            .expect("NonAddressable banner");
        let mut view_state = make_view_state();
        view_state.cursor_index = banner_idx;
        let res = get_disassembly_cursor_impl(&app_state, &view_state)
            .expect("get_disassembly_cursor should succeed");
        assert_eq!(res["content"][0]["text"], "NonAddressable (R1)");
    }

    #[test]
    fn test_get_disassembly_cursor_preserves_physical_address_on_non_addressable_pre_label() {
        let mut app_state = make_app_state(0x0800, 16);
        app_state
            .create_add_region_command(AddressRegion {
                id: RegionId(1),
                file_start: 8,
                file_end: 16,
                kind: RegionKind::NonAddressable,
                name: Some("blob".to_string()),
                pre_label: Some("na_hdr".to_string()),
                disallow_inward: false,
                disallow_outward: false,
            })
            .expect("add NonAddressable R1 with PreLabel")
            .apply(&mut app_state);
        app_state.disassemble();

        let pre_idx = app_state
            .line_index_for_pre_label(RegionId(1))
            .expect("NonAddressable PreLabel");
        let mut view_state = make_view_state();
        view_state.cursor_index = pre_idx;
        let res = get_disassembly_cursor_impl(&app_state, &view_state)
            .expect("get_disassembly_cursor should succeed on PreLabel");
        assert_eq!(res["content"][0]["text"], "$0808 (R1)");
    }
}
