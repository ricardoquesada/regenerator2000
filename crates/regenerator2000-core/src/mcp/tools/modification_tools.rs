//! MCP tool handlers for modifying assembly state, labels, symbolic offset expressions,
//! comments, block types, immediate formats, and project enums.
//!
//! This module defines JSON schemas and handlers that mutate [`AppState`] via shared core methods.
//! Tools include `r2000_set_symbolic_offset`, Tier 2 expressions in `r2000_set_label_name`, and
//! signed displacements in `r2000_set_immediate_format`.

use crate::commands::Command;
use crate::cpu::AddressingMode;
use crate::disassembler::symbols;
#[cfg(test)]
use crate::mcp::handler;
#[cfg(test)]
use crate::mcp::tools::common;
use crate::mcp::tools::common::{
    ExternalPolicy, OffsetKeyName, check_address_range_ambiguity, convert_region,
    make_ambiguous_spaces_error, make_mcp_error, parse_address_arg, parse_optional_address_arg,
    parse_optional_region_id_arg, parse_optional_scope_vars_arg, parse_optional_usize_arg,
    resolve_mcp_location, resolve_mcp_offset_range, validate_region_exists,
};
use crate::mcp::types::McpError;
use crate::state::symbolic_offsets::{
    SymbolicBaseCache, SymbolicOffsetEvalSpec, SymbolicOffsetPlan, SymbolicOffsetPlanError,
    SymbolicTargetTier, ZeroDisplacementPolicy,
};
use crate::state::types::{
    Addr, BlockType, CommentKind, EnumDefinition, ImmediateFormat, LabelKind, LabelLocality,
    OffsetAddressing, OffsetRadix, SymbolicOffset, SymbolicOffsetBase,
};
use crate::state::{
    AddressRegion, AppState, DecodeBasicCommand, ExternalSpace, Location, RegionKind,
    RemoveScopeCommand, ResolutionTarget, ScopeLabelUpdate, ScopeVarsUpdate, TargetSpace,
    UpdateScopeCommand,
};
#[cfg(test)]
use rmcp::model::ListToolsResult;
use serde_json::{Value, json};
use std::collections::BTreeMap;
#[cfg(test)]
use std::mem;

/// Returns JSON schemas for memory modification and state-mutation tools.
#[must_use]
pub fn tool_schemas() -> Vec<Value> {
    vec![
        json!({
            "name": "r2000_disassemble",
            "description": "Run recursive flow disassembly starting at a specified address or byte offset. Provide 'address' (with optional 'region_id') or 'offset'.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "address": { "type": "integer", "description": "Start address to disassemble (decimal)." },
                    "offset": { "type": "integer", "description": "Optional 0-based byte offset in raw_data to disambiguate overlays." },
                    "region_id": { "type": "integer", "description": "Optional address region ID (>= 1) to disambiguate overlaid addresses." }
                }
            }
        }),
        json!({
            "name": "r2000_set_label_name",
            "description": "Set or delete a user-defined label (or global symbolic offset expression such as 'zp_ptr + 1') at a specific MOS 6502 memory address or byte offset. Use this tool to name subroutines, variables, jump targets, or pointer/struct fields. Provide 'address' (with optional 'region_id') or 'offset'.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "address": { "type": "integer", "description": "The memory address where the label should be set (decimal, e.g. 4096 for $1000)." },
                    "offset": { "type": "integer", "description": "Optional 0-based byte offset in raw_data to disambiguate overlays." },
                    "region_id": { "type": "integer", "description": "Optional address region ID (>= 1) to disambiguate overlaid or isolated external addresses." },
                    "name": { "type": "string", "description": "Label name (e.g. 'init_screen'), symbolic offset expression (e.g. 'zp_ptr + 1'), or '' to delete an existing user label or symbolic offset." }
                },
                "required": ["name"]
            }
        }),
        json!({
            "name": "r2000_set_symbolic_offset",
            "description": "Format an operand, address table (including Lo/Hi, Hi/Lo, or contiguous RTS target-1 tables), or target address as a symbolic offset (e.g. 'zp_ptr + 1', 'sub_C100 - 1'). For RTS dispatch tables, first set data_type to 'address', 'lo_hi_address', or 'hi_lo_address' (never 'word', 'lo_hi_word', or 'hi_lo_word'), then apply offset: -1 with scope: 'operand'. Pass 'address'/'file_offset' for one site or address, or pass 'start_address'/'end_address' (or 'start_offset'/'end_offset') for a table or struct range. Pass optional 'region_id' to disambiguate overlays. Set the offset with 'expression' ('zp_ptr + 1' or '' to clear), 'base' (name or address), or 'offset' (signed integer, 0 to clear).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "address": { "type": "integer", "description": "Single instruction, table entry, or target memory address (decimal)." },
                    "file_offset": { "type": "integer", "description": "Optional 0-based byte offset in raw_data for a single site (leaves 'offset' free for signed byte displacement)." },
                    "start_address": { "type": "integer", "description": "Start address (inclusive, decimal) when applying to an address table or struct range." },
                    "end_address": { "type": "integer", "description": "End address (inclusive, decimal) when applying to an address table or struct range." },
                    "start_offset": { "type": "integer", "description": "Optional inclusive start byte offset in raw_data for a table or struct range." },
                    "end_offset": { "type": "integer", "description": "Optional inclusive end byte offset in raw_data for a table or struct range." },
                    "region_id": { "type": "integer", "description": "Optional address region ID (>= 1) to disambiguate overlaid or isolated external addresses." },
                    "expression": { "type": "string", "description": "Symbolic expression such as 'zp_ptr + 1', 'sub_C100 - 1', 'SCREEN_RAM + $28', or '' to clear." },
                    "base": { "type": ["string", "integer"], "description": "Base symbol name (e.g. 'zp_ptr', 'SCREEN_RAM') or base address (e.g. 251 or '$00FB'). Automatically calculates offset = effective_address - base." },
                    "offset": { "type": "integer", "description": "Signed byte displacement from base (e.g. -1 for RTS dispatch tables or 1-based indexed loops, +1 for pointer high byte, 0 to clear). Automatically calculates base = effective_address - offset." },
                    "scope": {
                        "type": "string",
                        "enum": ["auto", "operand", "address"],
                        "description": "'operand' sets a per-site offset on the instruction or address table ('address', 'lo_hi_address', 'hi_lo_address') at address/range. 'address' sets a global offset on the target address across all references (or across a byte/word struct range). Default 'auto' uses 'operand' on instructions or address tables, and 'address' when no operand or address table exists (such as 'byte', 'word', or 'lo_hi_word' blocks). Pass explicit 'operand' for address/RTS tables."
                    },
                    "radix": {
                        "type": "string",
                        "enum": ["decimal", "hex"],
                        "description": "Offset radix ('decimal' -> '+ 40', 'hex' -> '+ $28'). Default: 'decimal'."
                    }
                }
            }
        }),
        json!({
            "name": "r2000_set_comment",
            "description": "Set or delete a comment at a specific address or byte offset. 'line' comments appear on their own line before the instruction (multi-line supported). 'side' comments appear inline on the instruction line. Pass an empty string (or omit 'comment') to delete an existing comment. Provide 'address' (with optional 'region_id') or 'offset'.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "address": { "type": "integer", "description": "The memory address for the comment (decimal, e.g. 4096 for $1000)." },
                    "offset": { "type": "integer", "description": "Optional 0-based byte offset in raw_data to disambiguate overlays or comment non-addressable bytes." },
                    "region_id": { "type": "integer", "description": "Optional address region ID (>= 1) to disambiguate overlaid or isolated external addresses." },
                    "comment": { "type": "string", "description": "Comment text (omit the leading comment prefix character), or an empty string to delete the existing comment." },
                    "type": {
                        "type": "string",
                        "enum": ["line", "side"],
                        "description": "'line' = comment on its own line before the instruction. 'side' = inline comment on the same line."
                    }
                },
                "required": ["type"]
            }
        }),
        json!({
            "name": "r2000_set_data_type",
            "description": "Set the block data type for a memory region (bytes, words, addresses, text, split tables, or external file; for executable code, prefer r2000_disassemble). Use 'address', 'lo_hi_address', or 'hi_lo_address' for pointer and jump tables—including RTS (target - 1) dispatch tables paired with r2000_set_symbolic_offset (offset: -1, scope: 'operand'). Reserve 'word', 'lo_hi_word', and 'hi_lo_word' for non-pointer numeric 16-bit values. Provide 'start_address'/'end_address' (with optional 'region_id') or 'start_offset'/'end_offset'.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "start_address": { "type": "integer", "description": "Start of the memory region (inclusive), decimal." },
                    "end_address":   { "type": "integer", "description": "End of the memory region (inclusive), decimal." },
                    "start_offset":  { "type": "integer", "description": "Optional inclusive start 0-based byte offset in raw_data." },
                    "end_offset":    { "type": "integer", "description": "Optional inclusive end 0-based byte offset in raw_data." },
                    "region_id":     { "type": "integer", "description": "Optional address region ID (>= 1) to disambiguate overlaid addresses." },
                    "data_type": {
                        "type": "string",
                        "enum": [
                            "code", "byte", "word", "address", "petscii", "screencode",
                            "lo_hi_address", "hi_lo_address", "lo_hi_word", "hi_lo_word",
                            "external_file", "undefined"
                        ],
                        "description": "Data type classification: 'address', 'lo_hi_address', or 'hi_lo_address' for 16-bit pointer or RTS (target - 1) tables (enables cross-references and r2000_set_symbolic_offset); 'word', 'lo_hi_word', or 'hi_lo_word' for numeric 16-bit constants; 'byte', 'petscii', 'screencode', 'external_file', 'undefined', or 'code'."
                    }
                },
                "required": ["data_type"]
            }
        }),
        json!({
            "name": "r2000_toggle_splitter",
            "description": "Toggle a block splitter at a specific address or byte offset. Splitters prevent the disassembler from merging adjacent blocks of the same type. Provide 'address' (with optional 'region_id') or 'offset'.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "address": { "type": "integer", "description": "The memory address where the splitter should be toggled (decimal)." },
                    "offset": { "type": "integer", "description": "Optional 0-based byte offset in raw_data to disambiguate overlays." },
                    "region_id": { "type": "integer", "description": "Optional address region ID (>= 1) to disambiguate overlaid addresses." }
                }
            }
        }),
        json!({
            "name": "r2000_set_immediate_format",
            "description": "Set the operand format for an immediate instruction at a specific address or byte offset. Supports hexadecimal, decimal, binary, and low/high byte references to a 16-bit address (with optional signed symbolic byte displacement). Provide 'address' (with optional 'region_id') or 'file_offset'.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "address": { "type": "integer", "description": "The address of the instruction (decimal)." },
                    "file_offset": { "type": "integer", "description": "Optional 0-based byte offset in raw_data for the instruction (leaves 'offset' free for signed byte displacement)." },
                    "region_id": { "type": "integer", "description": "Optional address region ID (>= 1) to disambiguate overlaid instructions." },
                    "format": {
                        "type": "string",
                        "enum": ["hex", "decimal", "binary", "low_byte", "high_byte"],
                        "description": "hex=$00, decimal=0, binary=%00000000, low_byte=#<p_ADDRESS, high_byte=#>p_ADDRESS."
                    },
                    "target_address": { "type": "integer", "description": "The 16-bit target address decimal (e.g. 60000 for $EA31). Required when format is 'low_byte' or 'high_byte'." },
                    "offset": { "type": "integer", "description": "Optional signed byte displacement (such as -1 for #<(sub_C100 - 1)). Accepts a base or effective target_address and checks the immediate operand byte." },
                    "radix": {
                        "type": "string",
                        "enum": ["decimal", "hex"],
                        "description": "Offset radix when offset is non-zero ('decimal' -> '- 1', 'hex' -> '- $1'). Default: 'decimal'."
                    }
                },
                "required": ["format"]
            }
        }),
        json!({
            "name": "r2000_create_project_enum",
            "description": "Create a new project-specific enum definition in the project state.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Unique alphanumeric identifier." },
                    "description": { "type": "string", "description": "Optional summary of the enum purpose." },
                    "variants": {
                        "type": "object",
                        "description": "Variant map where keys are numeric strings (decimal, hex 0x/$, bin 0b/%) and values are variant names."
                    }
                },
                "required": ["name", "variants"]
            }
        }),
        json!({
            "name": "r2000_update_project_enum",
            "description": "Update or rename an existing project-specific enum.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Existing name of the enum to update." },
                    "new_name": { "type": "string", "description": "Optional new name when renaming the enum." },
                    "description": { "type": "string", "description": "Optional updated summary of the enum purpose." },
                    "variants": { "type": "object", "description": "Variant map." }
                },
                "required": ["name"]
            }
        }),
        json!({
            "name": "r2000_delete_project_enum",
            "description": "Delete a project-specific enum definition.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Name of the enum to delete." },
                    "force": { "type": "boolean", "description": "When true, forces deletion even if the enum is in use. Defaults to false." }
                },
                "required": ["name"]
            }
        }),
        json!({
            "name": "r2000_apply_enum_usage",
            "description": "Apply or clear an enum usage annotation for an immediate operand at a specific address or byte offset. Provide 'address' (with optional 'region_id') or 'offset'.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "address": { "type": "integer", "description": "The address of the instruction (decimal)." },
                    "offset": { "type": "integer", "description": "Optional 0-based byte offset in raw_data to disambiguate overlays." },
                    "region_id": { "type": "integer", "description": "Optional address region ID (>= 1) to disambiguate overlaid instructions." },
                    "name": { "type": "string", "description": "Name of the enum to apply, or empty string to clear." }
                }
            }
        }),
        json!({
            "name": "r2000_set_region",
            "description": "Create or update an explicit Address Region (relocated/pseudo-PC overlay or non-addressable padding span). Omit 'region_id' to create a new region; pass 'region_id' to update an existing region.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "region_id": { "type": "integer", "description": "Optional existing region ID (>= 1). Omit to create a new region." },
                    "start_offset": { "type": "integer", "description": "Inclusive 0-based byte offset in raw_data (required when creating)." },
                    "end_offset": { "type": "integer", "description": "Exclusive 0-based byte offset in raw_data (required when creating; must satisfy start_offset < end_offset <= binary size)." },
                    "kind": {
                        "type": "string",
                        "enum": ["relocated", "non_addressable"],
                        "description": "Region addressing mode. Default: 'relocated' on creation (or preserves existing kind on update)."
                    },
                    "runtime_origin": { "type": ["integer", "string"], "description": "16-bit runtime origin address (decimal or hex string) for 'relocated' regions (required when creating a relocated region)." },
                    "name": { "type": ["string", "null"], "description": "Optional human-readable region name (pass null or '' on update to clear)." },
                    "pre_label": { "type": ["string", "null"], "description": "Optional physical storage label emitted outside the pseudo-PC directive (pass null or '' on update to clear)." },
                    "disallow_inward": { "type": "boolean", "description": "Prevent references outside this region from resolving into it. Default: false." },
                    "disallow_outward": { "type": "boolean", "description": "Isolate outward references from this region into its own external space. Default: false." }
                }
            }
        }),
        json!({
            "name": "r2000_remove_region",
            "description": "Remove an explicit Address Region by ID and prune dangling isolated labels, annotations, and pins.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "region_id": { "type": "integer", "description": "Non-zero ID of the address region to remove." }
                },
                "required": ["region_id"]
            }
        }),
        json!({
            "name": "r2000_set_target_region",
            "description": "Pin or clear the target address space for an instruction or pointer site whose operand matches an overlaid address. Provide 'address' (with optional 'region_id') or 'offset' for the referencing site.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "address": { "type": "integer", "description": "Address of the referencing instruction or pointer site (decimal)." },
                    "offset": { "type": "integer", "description": "Optional 0-based byte offset in raw_data of the referencing site." },
                    "region_id": { "type": "integer", "description": "Optional source region ID (>= 1) when the referencing site itself sits inside an overlay." },
                    "target_region": { "type": ["integer", "string", "null"], "description": "Destination target space: region ID integer (e.g. 1), 'R1', 'base' for Base Space, or 'clear'/'auto'/null (or omit) to remove the pin." }
                }
            }
        }),
        json!({
            "name": "r2000_update_scope",
            "description": "Resize, move, relabel, or update scoped zero-page variable aliases on an existing lexical scope within its current address space. Identify the scope with any 'address' (plus optional 'region_id') or 'offset' inside it.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "address": { "type": "integer", "description": "Any 6502 address inside the existing scope (decimal)." },
                    "offset": { "type": "integer", "description": "Optional 0-based byte offset inside the existing scope." },
                    "region_id": { "type": "integer", "description": "Optional address region ID (>= 1) to disambiguate overlaid addresses." },
                    "start_address": { "type": ["integer", "string"], "description": "Optional new inclusive start address in the same address space (decimal or hex string)." },
                    "end_address": { "type": ["integer", "string"], "description": "Optional new inclusive end address in the same address space (decimal or hex string)." },
                    "start_offset": { "type": "integer", "description": "Optional new inclusive 0-based start byte offset in raw_data." },
                    "end_offset": { "type": "integer", "description": "Optional new inclusive 0-based end byte offset in raw_data." },
                    "label": { "type": ["string", "null"], "description": "Optional global label for the scope start. Omit to keep existing labels; pass '' or null to clear." },
                    "variables": { "type": ["object", "null"], "additionalProperties": { "type": "string" }, "description": "Optional map of zero-page addresses ($00-$FF, e.g. '$FB' or '0xFB') to scoped variable alias names. Omit to keep existing variables; pass {} or null to clear." }
                }
            }
        }),
        json!({
            "name": "r2000_remove_scope",
            "description": "Remove the lexical scope containing the specified address or byte offset. Preserves any existing label at the scope start.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "address": { "type": "integer", "description": "Any 6502 address inside the scope to remove (decimal)." },
                    "offset": { "type": "integer", "description": "Optional 0-based byte offset inside the scope to remove." },
                    "region_id": { "type": "integer", "description": "Optional address region ID (>= 1) to disambiguate overlaid addresses." }
                }
            }
        }),
        json!({
            "name": "r2000_decode_basic",
            "description": "Decode a tokenized Commodore BASIC program (V2.0/V3.5/V4.0/V7.0) natively. Formats next-line pointers as Address, line numbers as Word, tokenized bodies as Byte, attaches detokenized BASIC statements as side comments, and flow-disassembles unmarked in-binary SYS entry points.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "address": { "type": ["integer", "string"], "description": "Optional start address of the BASIC program (decimal or hex string). Defaults to byte offset 0 when neither address nor offset is given." },
                    "offset": { "type": "integer", "description": "Optional 0-based start byte offset in raw_data. Defaults to offset 0 when neither address nor offset is given." },
                    "end_offset": { "type": "integer", "description": "Optional inclusive 0-based end byte offset limit in raw_data." },
                    "region_id": { "type": "integer", "description": "Optional address region ID (>= 1) to disambiguate overlaid addresses or start at a region's first byte." }
                }
            }
        }),
    ]
}

/// Dispatches state-modification tool calls by `name`.
///
/// Returns `Some(Ok(value))` on success, `Some(Err(McpError))` on failure, or `None`
/// if `name` does not match a modification tool.
pub fn handle_call(
    name: &str,
    args: &Value,
    app_state: &mut AppState,
) -> Option<Result<Value, McpError>> {
    match name {
        "r2000_disassemble" => Some(disassemble_impl(app_state, args)),
        "r2000_set_label_name" => Some(set_label_name_impl(app_state, args)),
        "r2000_set_symbolic_offset" => Some(set_symbolic_offset_impl(app_state, args)),
        "r2000_set_comment" => Some(set_comment_impl(app_state, args)),
        "r2000_set_data_type" => Some(set_data_type_impl(app_state, args)),
        "r2000_toggle_splitter" => Some(toggle_splitter_impl(app_state, args)),
        "r2000_set_immediate_format" => Some(set_immediate_format_mcp_impl(app_state, args)),
        "r2000_create_project_enum" => Some(create_project_enum_mcp(app_state, args)),
        "r2000_update_project_enum" => Some(update_project_enum_mcp(app_state, args)),
        "r2000_delete_project_enum" => Some(delete_project_enum_mcp(app_state, args)),
        "r2000_apply_enum_usage" => Some(apply_enum_usage_impl(app_state, args)),
        "r2000_set_region" => Some(set_region_impl(app_state, args)),
        "r2000_remove_region" => Some(remove_region_impl(app_state, args)),
        "r2000_set_target_region" => Some(set_target_region_impl(app_state, args)),
        "r2000_update_scope" => Some(update_scope_impl(app_state, args)),
        "r2000_remove_scope" => Some(remove_scope_impl(app_state, args)),
        "r2000_decode_basic" => Some(decode_basic_impl(app_state, args)),
        _ => None,
    }
}

/// Resizes, moves, or relabels the lexical scope containing the specified address or byte offset.
///
/// # Errors
///
/// Returns [`McpError`] (`-32602`) if the anchor is invalid or not inside a scope, if conflicting
/// start/end parameters are provided, or if the updated bounds or label fail validation.
fn update_scope_impl(app_state: &mut AppState, args: &Value) -> Result<Value, McpError> {
    let resolved = resolve_mcp_location(
        app_state,
        args,
        OffsetKeyName::Offset,
        ExternalPolicy::Reject,
    )?;
    let anchor_off = resolved.offset.ok_or_else(|| {
        make_mcp_error(-32602, "Scope target must resolve to an in-binary offset")
    })?;
    let old_span = app_state
        .enclosing_scope_for_offset(anchor_off)
        .ok_or_else(|| {
            make_mcp_error(
                -32602,
                format!("No scope contains {}", resolved.display_label()),
            )
        })?;

    let start_offset_arg = parse_optional_usize_arg(args, "start_offset")?;
    let end_offset_arg = parse_optional_usize_arg(args, "end_offset")?;
    let start_addr_arg = parse_optional_address_arg(args, "start_address")?;
    let end_addr_arg = parse_optional_address_arg(args, "end_address")?;

    if start_offset_arg.is_some() && start_addr_arg.is_some() {
        return Err(make_mcp_error(
            -32602,
            "Cannot specify both 'start_offset' and 'start_address'",
        ));
    }
    if end_offset_arg.is_some() && end_addr_arg.is_some() {
        return Err(make_mcp_error(
            -32602,
            "Cannot specify both 'end_offset' and 'end_address'",
        ));
    }

    let new_start = if let Some(off) = start_offset_arg {
        off
    } else if let Some(addr) = start_addr_arg {
        app_state
            .resolve_addr_in_same_space(old_span.start, addr)
            .map_err(|msg| make_mcp_error(-32602, msg))?
    } else {
        old_span.start
    };

    let new_end = if let Some(off) = end_offset_arg {
        off
    } else if let Some(addr) = end_addr_arg {
        app_state
            .resolve_addr_in_same_space(old_span.start, addr)
            .map_err(|msg| make_mcp_error(-32602, msg))?
    } else {
        old_span.end
    };

    let label_update = match args.get("label") {
        None => ScopeLabelUpdate::Unchanged,
        Some(Value::Null) => ScopeLabelUpdate::Set(None),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                ScopeLabelUpdate::Set(None)
            } else {
                ScopeLabelUpdate::Set(Some(trimmed.to_string()))
            }
        }
        Some(_) => {
            return Err(make_mcp_error(
                -32602,
                "Invalid 'label' (expected a string or null)",
            ));
        }
    };

    let vars_update = match args.get("variables") {
        None => ScopeVarsUpdate::Unchanged,
        Some(Value::Null) => ScopeVarsUpdate::Set(BTreeMap::new()),
        Some(_) => ScopeVarsUpdate::Set(
            parse_optional_scope_vars_arg(args, "variables")?.unwrap_or_default(),
        ),
    };

    let UpdateScopeCommand {
        command,
        start_addr,
        end_addr,
    } = app_state
        .create_update_scope_command(
            old_span.start,
            new_start,
            new_end,
            &label_update,
            &vars_update,
        )
        .map_err(|msg| make_mcp_error(-32602, msg))?;

    let text = if let Some(cmd) = command {
        let outcome = app_state.apply_command_with_analysis(cmd);
        format!(
            "Updated scope to {start_addr}..={end_addr}. {}",
            outcome.status_message
        )
    } else {
        format!("No changes made to scope at {start_addr}..={end_addr}.")
    };

    Ok(json!({
        "content": [{
            "type": "text",
            "text": text
        }]
    }))
}

/// Decodes a tokenized Commodore BASIC program natively via [`AppState::create_decode_basic_command`].
///
/// # Errors
///
/// Returns [`McpError`] (`-32602`) when target parameters are invalid, the target system does not
/// support Commodore BASIC, or no valid BASIC lines can be decoded at the requested start offset.
fn decode_basic_impl(app_state: &mut AppState, args: &Value) -> Result<Value, McpError> {
    let has_location = args.get("address").is_some_and(|v| !v.is_null())
        || args.get("offset").is_some_and(|v| !v.is_null())
        || args.get("file_offset").is_some_and(|v| !v.is_null());
    let start_offset = if has_location {
        let resolved = resolve_mcp_location(
            app_state,
            args,
            OffsetKeyName::Offset,
            ExternalPolicy::Reject,
        )?;
        resolved.offset.ok_or_else(|| {
            make_mcp_error(-32602, "BASIC start must resolve to an in-binary offset")
        })?
    } else if args.get("region_id").is_some_and(|v| !v.is_null()) {
        let Some(rid) = parse_optional_region_id_arg(args, "region_id")? else {
            return Err(make_mcp_error(-32602, "Invalid 'region_id' argument"));
        };
        let region = app_state.address_map.region_by_id(rid).ok_or_else(|| {
            make_mcp_error(-32602, format!("Address Region R{} not found", rid.0))
        })?;
        region.file_start
    } else {
        0
    };
    let end_limit = match parse_optional_usize_arg(args, "end_offset")? {
        Some(end_off) => {
            if end_off >= app_state.raw_data.len() {
                return Err(make_mcp_error(
                    -32602,
                    format!(
                        "'end_offset' ({end_off}) is out of bounds for binary length {}",
                        app_state.raw_data.len()
                    ),
                ));
            }
            if end_off < start_offset {
                return Err(make_mcp_error(
                    -32602,
                    format!("'end_offset' ({end_off}) must be >= start offset ({start_offset})"),
                ));
            }
            Some(end_off.saturating_add(1))
        }
        None => None,
    };

    let DecodeBasicCommand {
        command,
        program,
        disassembled_sys,
    } = app_state
        .create_decode_basic_command(start_offset, end_limit)
        .map_err(|msg| make_mcp_error(-32602, msg))?;

    let outcome = app_state.apply_command_with_analysis(command);
    let lines_json: Vec<Value> = program
        .lines
        .iter()
        .map(|l| {
            json!({
                "address": l.address,
                "offset": l.offset,
                "line_number": l.line_number,
                "text": l.text,
                "sys_target": l.sys_target,
                "sys_targets": l.sys_targets,
            })
        })
        .collect();

    Ok(json!({
        "content": [{
            "type": "text",
            "text": serde_json::to_string_pretty(&json!({
                "dialect": program.dialect.to_string(),
                "start_offset": program.start_offset,
                "end_offset": program.end_offset,
                "line_count": program.lines.len(),
                "first_sys_target": program.first_sys_target,
                "disassembled_sys": disassembled_sys,
                "lines": lines_json,
                "status": outcome.status_message,
            })).unwrap_or_default()
        }]
    }))
}

/// Removes the lexical scope containing the specified address or byte offset.
///
/// # Errors
///
/// Returns [`McpError`] (`-32602`) if the location is invalid or not inside an active scope.
fn remove_scope_impl(app_state: &mut AppState, args: &Value) -> Result<Value, McpError> {
    let resolved = resolve_mcp_location(
        app_state,
        args,
        OffsetKeyName::Offset,
        ExternalPolicy::Reject,
    )?;
    let anchor_off = resolved.offset.ok_or_else(|| {
        make_mcp_error(-32602, "Scope target must resolve to an in-binary offset")
    })?;
    let RemoveScopeCommand {
        command,
        start_addr,
        end_addr,
    } = app_state
        .create_remove_scope_command(anchor_off)
        .map_err(|msg| make_mcp_error(-32602, msg))?;
    let outcome = app_state.apply_command_with_analysis(command);

    Ok(json!({
        "content": [{
            "type": "text",
            "text": format!(
                "Removed scope {start_addr}..={end_addr}. {}",
                outcome.status_message
            )
        }]
    }))
}

/// Runs recursive flow disassembly from `args["address"]` / `args["offset"]` and records an
/// undoable batch command.
///
/// # Errors
///
/// Returns [`McpError`] if parameters are missing, invalid, outside the loaded binary range,
/// inside a non-addressable region, or ambiguous across overlays.
fn disassemble_impl(app_state: &mut AppState, args: &Value) -> Result<Value, McpError> {
    let resolved = resolve_mcp_location(
        app_state,
        args,
        OffsetKeyName::Offset,
        ExternalPolicy::Allow,
    )?;
    let Some(start_off) = resolved.offset else {
        let addr_desc = resolved
            .address
            .map_or_else(|| "unknown".to_string(), |a| format!("${a:04X}"));
        return Err(make_mcp_error(
            -32602,
            format!(
                "Address {addr_desc} is out of bounds (Origin: ${:04X})",
                app_state.origin().0
            ),
        ));
    };
    let Some(address) = resolved.address else {
        return Err(make_mcp_error(
            -32602,
            format!("Byte offset +${start_off:04X} is inside a non-addressable region"),
        ));
    };

    if app_state.flow_disassemble_from_offset(start_off) == 0 {
        return Ok(json!({
            "content": [{
                "type": "text",
                "text": format!("No new code found starting at ${:04X}", address.0)
            }]
        }));
    }

    let msg = if app_state.settings.auto_analyze {
        "Analysis Complete"
    } else {
        "Auto-analysis disabled"
    };
    let target_desc = resolved.display_label();
    Ok(json!({
        "content": [{
            "type": "text",
            "text": format!("Disassembled successfully starting at {target_desc}. {msg}")
        }]
    }))
}

/// Sets or deletes a user label (or Tier 2 symbolic offset expression) at `args["address"]` or `args["offset"]`.
///
/// # Errors
///
/// Returns [`McpError`] if location or `"name"` is missing/ambiguous or if label/expression checks fail.
fn set_label_name_impl(app_state: &mut AppState, args: &Value) -> Result<Value, McpError> {
    let resolved = resolve_mcp_location(
        app_state,
        args,
        OffsetKeyName::Offset,
        ExternalPolicy::Allow,
    )?;
    let Some(address) = resolved.address else {
        return Err(make_mcp_error(
            -32602,
            format!(
                "Cannot set label at non-addressable byte offset +${:04X}",
                resolved.offset.unwrap_or(0)
            ),
        ));
    };
    let label_name = args
        .get("name")
        .and_then(|v| v.as_str())
        .ok_or_else(|| make_mcp_error(-32602, "Missing or invalid 'name'"))?;

    let applied_offset = app_state
        .apply_user_label_or_address_offset_at(
            resolved.location,
            address,
            label_name,
            LabelLocality::Global,
            None,
        )
        .map_err(|msg| make_mcp_error(-32602, msg))?;

    let target_desc = resolved.display_label();
    let msg = if let Some(sym) = applied_offset {
        let expr =
            app_state.format_symbolic_offset_at(sym, None, OffsetAddressing::for_address(address));
        format!("Label set at {target_desc} ({expr})")
    } else {
        format!("Label set at {target_desc}")
    };

    Ok(json!({ "content": [{ "type": "text", "text": msg }] }))
}

/// Requested scope parameter for `r2000_set_symbolic_offset`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SymbolicScopeArg {
    Auto,
    Operand,
    Address,
}

/// Normalized symbolic-offset input parsed from MCP arguments.
#[derive(Debug, Clone)]
struct OffsetInputSpec {
    input: String,
    override_radix: Option<OffsetRadix>,
    is_clear: bool,
}

impl OffsetInputSpec {
    /// Parses an [`OffsetInputSpec`] from `args` and rejects ambiguous `'base'` with `'offset': 0`.
    fn from_args(args: &Value, explicit_radix: Option<OffsetRadix>) -> Result<Self, McpError> {
        let expr_opt = match args.get("expression") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => Some(s.as_str()),
            Some(_) => {
                return Err(make_mcp_error(
                    -32602,
                    "Invalid 'expression' (expected a string)",
                ));
            }
        };
        let base_opt = parse_optional_base_token(args)?;
        let offset_opt = parse_optional_i16_offset(args, "offset")?;
        let default_radix = Some(explicit_radix.unwrap_or(OffsetRadix::Decimal));

        match (expr_opt, base_opt, offset_opt) {
            (Some(expr), None, None) => Ok(Self {
                input: expr.to_string(),
                override_radix: explicit_radix,
                is_clear: AppState::is_symbolic_clear_input(expr),
            }),
            (Some(_), _, _) => Err(make_mcp_error(
                -32602,
                "Provide either 'expression' or 'base'/'offset', not both",
            )),
            (None, Some(base), None) => Ok(Self {
                input: base,
                override_radix: default_radix,
                is_clear: false,
            }),
            (None, None, Some(0)) => Ok(Self {
                input: String::new(),
                override_radix: None,
                is_clear: true,
            }),
            (None, None, Some(offset)) => Ok(Self {
                input: format!("{offset:+}"),
                override_radix: default_radix,
                is_clear: false,
            }),
            (None, Some(_), Some(0)) => Err(make_mcp_error(
                -32602,
                "Do not combine 'base' with 'offset' 0. Pass 'offset': 0 or 'expression': '' to clear.",
            )),
            (None, Some(base), Some(offset)) => {
                let sign = if offset >= 0 { '+' } else { '-' };
                let mag = offset.unsigned_abs();
                let radix = explicit_radix.unwrap_or(OffsetRadix::Decimal);
                let input = match radix {
                    OffsetRadix::Decimal => format!("{base} {sign} {mag}"),
                    OffsetRadix::Hex => format!("{base} {sign} ${mag:x}"),
                };
                Ok(Self {
                    input,
                    override_radix: Some(radix),
                    is_clear: false,
                })
            }
            (None, None, None) => Err(make_mcp_error(
                -32602,
                "Missing offset specification: provide 'expression', 'base', or 'offset'",
            )),
        }
    }

    /// Borrows this specification as a shared [`SymbolicOffsetEvalSpec`].
    #[must_use]
    fn as_eval_spec(&self) -> SymbolicOffsetEvalSpec<'_> {
        SymbolicOffsetEvalSpec {
            input: &self.input,
            override_radix: self.override_radix,
            is_clear: self.is_clear,
            zero_displacement: ZeroDisplacementPolicy::SkipOrReject,
        }
    }
}

/// Parses an optional signed 16-bit displacement from `args[key]` strictly via [`Value::as_i64`].
///
/// Never uses `Value::as_u64` as the primary parser because negative JSON integers (such as `-1`
/// for `RTS` dispatch tables and 1-based loops) return `None` from `as_u64()`.
///
/// # Errors
///
/// Returns [`McpError`] (`code == -32602`) if `args[key]` is non-null and either is not an integer
/// or overflows `i16::MIN..=i16::MAX`.
fn parse_optional_i16_offset(args: &Value, key: &str) -> Result<Option<i16>, McpError> {
    let Some(val) = args.get(key).filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let raw = val.as_i64().ok_or_else(|| {
        if val.as_u64().is_some() {
            make_mcp_error(
                -32602,
                format!(
                    "Offset in '{key}' overflows signed 16-bit displacement range (-32768..=32767)"
                ),
            )
        } else {
            make_mcp_error(
                -32602,
                format!("Invalid '{key}': expected a signed integer (e.g. -1, 0, 1)"),
            )
        }
    })?;
    let offset = i16::try_from(raw).map_err(|_| {
        make_mcp_error(
            -32602,
            format!(
                "Offset {raw} in '{key}' overflows signed 16-bit displacement range (-32768..=32767)"
            ),
        )
    })?;
    Ok(Some(offset))
}

/// Parses an optional `"radix"` parameter (`"decimal"` or `"hex"`).
fn parse_optional_radix(args: &Value) -> Result<Option<OffsetRadix>, McpError> {
    let Some(val) = args.get("radix").filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let s = val.as_str().ok_or_else(|| {
        make_mcp_error(-32602, "Invalid 'radix' (expected \"decimal\" or \"hex\")")
    })?;
    match s.trim().to_ascii_lowercase().as_str() {
        "decimal" | "dec" => Ok(Some(OffsetRadix::Decimal)),
        "hex" | "hexadecimal" => Ok(Some(OffsetRadix::Hex)),
        other => Err(make_mcp_error(
            -32602,
            format!("Invalid 'radix' value \"{other}\": expected \"decimal\" or \"hex\""),
        )),
    }
}

/// Parses an optional `"scope"` parameter (`"auto"`, `"operand"`, or `"address"`).
fn parse_symbolic_scope_arg(args: &Value) -> Result<SymbolicScopeArg, McpError> {
    let Some(val) = args.get("scope").filter(|v| !v.is_null()) else {
        return Ok(SymbolicScopeArg::Auto);
    };
    let s = val.as_str().ok_or_else(|| {
        make_mcp_error(
            -32602,
            "Invalid 'scope' (expected \"auto\", \"operand\", or \"address\")",
        )
    })?;
    match s.trim().to_ascii_lowercase().as_str() {
        "auto" => Ok(SymbolicScopeArg::Auto),
        "operand" => Ok(SymbolicScopeArg::Operand),
        "address" => Ok(SymbolicScopeArg::Address),
        other => Err(make_mcp_error(
            -32602,
            format!(
                "Invalid 'scope' value \"{other}\": expected \"auto\", \"operand\", or \"address\""
            ),
        )),
    }
}

/// Parses an optional `"base"` parameter (16-bit integer address or symbol/hex string).
fn parse_optional_base_token(args: &Value) -> Result<Option<String>, McpError> {
    let Some(val) = args.get("base").filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    if let Some(i) = val.as_i64() {
        let addr = u16::try_from(i).map_err(|_| {
            make_mcp_error(-32602, format!("Base address out of range (0-65535): {i}"))
        })?;
        return Ok(Some(format!("${addr:04X}")));
    }
    if let Some(u) = val.as_u64() {
        let addr = u16::try_from(u).map_err(|_| {
            make_mcp_error(-32602, format!("Base address out of range (0-65535): {u}"))
        })?;
        return Ok(Some(format!("${addr:04X}")));
    }
    if let Some(s) = val.as_str() {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            return Err(make_mcp_error(-32602, "Parameter 'base' cannot be empty"));
        }
        if trimmed.contains(['+', '-']) {
            return Err(make_mcp_error(
                -32602,
                "Parameter 'base' must be a symbol name or base address without '+'/'-' (use 'expression' for full expressions)",
            ));
        }
        return Ok(Some(trimmed.to_string()));
    }
    Err(make_mcp_error(
        -32602,
        "Invalid 'base': expected a symbol name string or 16-bit integer address",
    ))
}

/// Target span parsed for `r2000_set_symbolic_offset`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SymbolicTargetSpan {
    InternalOffsets {
        start_offset: usize,
        end_offset: usize,
        start_addr: Addr,
        end_addr: Addr,
    },
    ExternalRange {
        start_addr: Addr,
        end_addr: Addr,
        space: ExternalSpace,
    },
}

impl SymbolicTargetSpan {
    #[must_use]
    fn display_range(&self) -> String {
        let (start, end) = match *self {
            Self::InternalOffsets {
                start_addr,
                end_addr,
                ..
            }
            | Self::ExternalRange {
                start_addr,
                end_addr,
                ..
            } => (start_addr, end_addr),
        };
        format!("${:04X}..=${:04X}", start.0, end.0)
    }
}

/// Resolves single-site or range arguments for `r2000_set_symbolic_offset` into a
/// [`SymbolicTargetSpan`].
fn resolve_symbolic_target_span(
    app_state: &AppState,
    args: &Value,
) -> Result<SymbolicTargetSpan, McpError> {
    let has_single = args.get("address").is_some_and(|v| !v.is_null())
        || args.get("file_offset").is_some_and(|v| !v.is_null());
    let has_range = args.get("start_address").is_some_and(|v| !v.is_null())
        || args.get("end_address").is_some_and(|v| !v.is_null())
        || args.get("start_offset").is_some_and(|v| !v.is_null())
        || args.get("end_offset").is_some_and(|v| !v.is_null());

    if has_single && has_range {
        return Err(make_mcp_error(
            -32602,
            "Provide either 'address'/'file_offset' or 'start_address'/'end_address'/'start_offset'/'end_offset', not both",
        ));
    }
    if !has_single && !has_range {
        return Err(make_mcp_error(
            -32602,
            "Provide either 'address'/'file_offset' or both 'start_address' and 'end_address'",
        ));
    }

    if has_single {
        let resolved = resolve_mcp_location(
            app_state,
            args,
            OffsetKeyName::FileOffset,
            ExternalPolicy::Allow,
        )?;
        let Some(addr) = resolved.address else {
            return Err(make_mcp_error(
                -32602,
                format!(
                    "Cannot apply symbolic offset at non-addressable byte offset +${:04X}",
                    resolved.offset.unwrap_or(0)
                ),
            ));
        };
        return match resolved.location {
            Location::Offset(off) => Ok(SymbolicTargetSpan::InternalOffsets {
                start_offset: off,
                end_offset: off,
                start_addr: addr,
                end_addr: addr,
            }),
            Location::External { addr, space } => Ok(SymbolicTargetSpan::ExternalRange {
                start_addr: addr,
                end_addr: addr,
                space,
            }),
            Location::PreLabel(rid) => Err(make_mcp_error(
                -32602,
                format!(
                    "Cannot apply symbolic offset to PreLabel of R{}; use scope 'operand' instead",
                    rid.0
                ),
            )),
        };
    }

    let has_off_range = args.get("start_offset").is_some_and(|v| !v.is_null())
        || args.get("end_offset").is_some_and(|v| !v.is_null());
    if has_off_range {
        let resolved = resolve_mcp_offset_range(app_state, args)?;
        let (Some(start_addr), Some(end_addr)) = (resolved.start_addr, resolved.end_addr) else {
            return Err(make_mcp_error(
                -32602,
                "Cannot apply symbolic offset inside a non-addressable region",
            ));
        };
        return Ok(SymbolicTargetSpan::InternalOffsets {
            start_offset: resolved.start_offset,
            end_offset: resolved.end_offset,
            start_addr,
            end_addr,
        });
    }

    let start_addr = parse_address_arg(args, "start_address")?;
    let end_addr = parse_address_arg(args, "end_address")?;
    if start_addr > end_addr {
        return Err(make_mcp_error(
            -32602,
            "start_address must be <= end_address",
        ));
    }

    if let Some(rid) = parse_optional_region_id_arg(args, "region_id")? {
        let region = validate_region_exists(app_state, rid)?;
        if let (Some(s), Some(e)) = (
            region.addr_to_offset(start_addr),
            region.addr_to_offset(end_addr),
        ) {
            return Ok(SymbolicTargetSpan::InternalOffsets {
                start_offset: s,
                end_offset: e,
                start_addr,
                end_addr,
            });
        }
        if region.disallow_outward
            && region.addr_to_offset(start_addr).is_none()
            && region.addr_to_offset(end_addr).is_none()
        {
            if let RegionKind::Relocated { runtime_origin } = region.kind
                && region.file_end > region.file_start
            {
                let span_len = (region.file_end - region.file_start - 1).min(0xFFFF) as u16;
                let r_end = runtime_origin.0.saturating_add(span_len);
                if start_addr.0 <= r_end && end_addr.0 >= runtime_origin.0 {
                    return Err(make_mcp_error(
                        -32602,
                        format!(
                            "Address range ${start_addr:04X}..=${end_addr:04X} mixes internal and external addresses for region R{}",
                            rid.0
                        ),
                    ));
                }
            }
            return Ok(SymbolicTargetSpan::ExternalRange {
                start_addr,
                end_addr,
                space: ExternalSpace::Isolated(rid),
            });
        }
        return Err(make_mcp_error(
            -32602,
            format!(
                "Address range ${start_addr:04X}..=${end_addr:04X} is outside region R{}",
                rid.0
            ),
        ));
    }

    check_address_range_ambiguity(app_state, start_addr, end_addr)?;
    let data_len = app_state.raw_data.len();
    let start_cands = app_state
        .address_map
        .all_offset_candidates_for_addr(start_addr, data_len);
    let end_cands = app_state
        .address_map
        .all_offset_candidates_for_addr(end_addr, data_len);

    match (start_cands.first(), end_cands.first()) {
        (Some(start_cand), Some(end_cand)) if start_cand.offset <= end_cand.offset => {
            let s = start_cand.offset;
            let e = end_cand.offset;
            if e >= app_state.address_map.span_end_at(s, data_len) {
                return Err(make_mcp_error(
                    -32602,
                    "Address range crosses an address region boundary; use 'start_offset'/'end_offset' or stay within a single region",
                ));
            }
            Ok(SymbolicTargetSpan::InternalOffsets {
                start_offset: s,
                end_offset: e,
                start_addr,
                end_addr,
            })
        }
        (Some(_), Some(_)) => Err(make_mcp_error(
            -32602,
            format!(
                "Address range ${start_addr:04X}..=${end_addr:04X} resolves to an inverted byte offset span"
            ),
        )),
        (None, None) => {
            if range_overlaps_internal_addr(app_state, start_addr, end_addr) {
                return Err(make_mcp_error(
                    -32602,
                    format!(
                        "Address range ${start_addr:04X}..=${end_addr:04X} mixes internal and external addresses"
                    ),
                ));
            }
            Ok(SymbolicTargetSpan::ExternalRange {
                start_addr,
                end_addr,
                space: ExternalSpace::Base,
            })
        }
        _ => Err(make_mcp_error(
            -32602,
            format!(
                "Address range ${start_addr:04X}..=${end_addr:04X} mixes internal and external addresses"
            ),
        )),
    }
}

/// Returns `true` if the inclusive 16-bit range `start..=end` overlaps any internal mapped byte
/// in Base Space or any [`RegionKind::Relocated`] region.
#[must_use]
fn range_overlaps_internal_addr(app_state: &AppState, start: Addr, end: Addr) -> bool {
    let data_len = app_state.raw_data.len();
    for region in app_state.address_map.regions() {
        if let RegionKind::Relocated { runtime_origin } = region.kind
            && region.file_end > region.file_start
        {
            let span_len = (region.file_end - region.file_start - 1).min(0xFFFF) as u16;
            let r_end = runtime_origin.0.saturating_add(span_len);
            if start.0 <= r_end && end.0 >= runtime_origin.0 {
                return true;
            }
        }
    }
    if data_len == 0 {
        return false;
    }
    let origin_u = usize::from(app_state.origin().0);
    let base_max_u = (origin_u + data_len).saturating_sub(1).min(0xFFFF);
    let check_start = usize::from(start.0).max(origin_u);
    let check_end = usize::from(end.0).min(base_max_u);
    if check_start > check_end {
        return false;
    }
    let mut off = check_start - origin_u;
    let end_off = check_end - origin_u;
    while off <= end_off {
        if let Some(region) = app_state.address_map.region_at_offset(off) {
            off = region.file_end;
            continue;
        }
        return true;
    }
    false
}

/// Converts a [`SymbolicOffsetPlanError`] into an MCP JSON-RPC error.
fn symbolic_plan_error_to_mcp(app_state: &AppState, err: SymbolicOffsetPlanError) -> McpError {
    match err {
        SymbolicOffsetPlanError::AmbiguousTarget { addr, spaces } => {
            make_ambiguous_spaces_error(app_state, addr, &spaces)
        }
        SymbolicOffsetPlanError::Message(msg) => make_mcp_error(-32602, msg),
    }
}

/// Applies or clears Tier 1 (`operand_offset`) or Tier 2 (`address_offset`) symbolic offsets
/// across a single address/offset or inclusive range.
///
/// # Errors
///
/// Returns [`McpError`] when address/offset arguments conflict, are ambiguous across overlays,
/// or when no offset input is given, or when any site fails bounds, zero-page base, or
/// expression checks.
fn set_symbolic_offset_impl(app_state: &mut AppState, args: &Value) -> Result<Value, McpError> {
    let target_span = resolve_symbolic_target_span(app_state, args)?;
    let scope_arg = parse_symbolic_scope_arg(args)?;
    let explicit_radix = parse_optional_radix(args)?;
    let spec = OffsetInputSpec::from_args(args, explicit_radix)?;
    let eval_spec = spec.as_eval_spec();

    let extracted_targets = match target_span {
        SymbolicTargetSpan::InternalOffsets {
            start_offset,
            end_offset,
            ..
        } => app_state.effective_targets_with_pair_in_offset_range(start_offset, end_offset),
        SymbolicTargetSpan::ExternalRange { .. } => Vec::new(),
    };

    let resolved_tier = match scope_arg {
        SymbolicScopeArg::Operand => SymbolicTargetTier::Operand,
        SymbolicScopeArg::Address => SymbolicTargetTier::Address,
        SymbolicScopeArg::Auto => match target_span {
            SymbolicTargetSpan::InternalOffsets {
                start_offset,
                end_offset,
                ..
            } => app_state.resolve_auto_symbolic_scope_for_offset_span(
                start_offset,
                end_offset,
                spec.is_clear,
                &extracted_targets,
            ),
            SymbolicTargetSpan::ExternalRange { .. } => SymbolicTargetTier::Address,
        },
    };

    let mut base_cache = SymbolicBaseCache::default();
    let span_desc = target_span.display_range();

    let plan = match resolved_tier {
        SymbolicTargetTier::Operand => {
            let SymbolicTargetSpan::InternalOffsets {
                start_offset,
                end_offset,
                ..
            } = target_span
            else {
                return Err(make_mcp_error(
                    -32602,
                    format!(
                        "Operand scope requires addresses inside loaded binary range, got {span_desc}"
                    ),
                ));
            };
            app_state.plan_operand_offset_range(
                start_offset,
                end_offset,
                &extracted_targets,
                &eval_spec,
                &span_desc,
                &mut base_cache,
            )
        }
        SymbolicTargetTier::Address => match target_span {
            SymbolicTargetSpan::InternalOffsets {
                start_offset,
                end_offset,
                ..
            } => {
                let clear_direct_start = spec.is_clear
                    && start_offset == end_offset
                    && app_state.should_clear_direct_address_offset(
                        Location::Offset(start_offset),
                        &extracted_targets,
                    );
                if !extracted_targets.is_empty() && !clear_direct_start {
                    app_state.plan_global_target_updates(
                        &extracted_targets,
                        &eval_spec,
                        &span_desc,
                        &mut base_cache,
                    )
                } else {
                    app_state.plan_direct_offset_range_address_updates(
                        start_offset,
                        end_offset,
                        &eval_spec,
                        &span_desc,
                        &mut base_cache,
                    )
                }
            }
            SymbolicTargetSpan::ExternalRange {
                start_addr,
                end_addr,
                space,
            } => app_state.plan_external_range_address_updates(
                start_addr,
                end_addr,
                space,
                &eval_spec,
                &span_desc,
                &mut base_cache,
            ),
        },
    }
    .map_err(|err| symbolic_plan_error_to_mcp(app_state, err))?;

    plan.apply(app_state);
    let action = if spec.is_clear { "Cleared" } else { "Set" };
    let msg = match &plan {
        SymbolicOffsetPlan::Operand { site_count, .. } => {
            format!("{action} operand symbolic offset on {site_count} site(s) in {span_desc}")
        }
        SymbolicOffsetPlan::Address { updates, .. } => {
            let count = updates.len();
            format!("{action} global symbolic offset on {count} address(es) in {span_desc}")
        }
    };
    Ok(json!({ "content": [{ "type": "text", "text": msg }] }))
}

/// Sets or deletes a user line or side comment at `args["address"]` or `args["offset"]`.
///
/// # Errors
///
/// Returns [`McpError`] if parameters are missing, invalid, ambiguous across overlays, or if
/// `"type"` is not `"line"` or `"side"`.
fn set_comment_impl(app_state: &mut AppState, args: &Value) -> Result<Value, McpError> {
    let resolved = resolve_mcp_location(
        app_state,
        args,
        OffsetKeyName::Offset,
        ExternalPolicy::Allow,
    )?;
    if args.get("text").is_some() {
        return Err(make_mcp_error(
            -32602,
            "Unexpected parameter 'text': use 'comment' instead",
        ));
    }
    let comment = match args.get("comment") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.as_str()),
        Some(_) => {
            return Err(make_mcp_error(
                -32602,
                "Invalid 'comment' (expected a string)",
            ));
        }
    };
    let comment_type = args
        .get("type")
        .and_then(|v| v.as_str())
        .ok_or_else(|| make_mcp_error(-32602, "Missing 'type' (expected \"line\" or \"side\")"))?;

    let kind = match comment_type {
        "side" => CommentKind::Side,
        "line" => CommentKind::Line,
        other => {
            return Err(make_mcp_error(
                -32602,
                format!("Invalid 'type' value \"{other}\": expected \"line\" or \"side\""),
            ));
        }
    };

    let command = app_state.create_set_comment_command_at(resolved.location, comment, kind);
    let is_clearing = matches!(
        &command,
        Command::SetUserSideComment {
            new_comment: None,
            ..
        } | Command::SetUserLineComment {
            new_comment: None,
            ..
        }
    );

    command.apply(app_state);
    app_state.push_command(command);
    app_state.disassemble();
    let target_desc = resolved.display_label();
    let msg = if is_clearing {
        format!("Comment removed at {target_desc}")
    } else {
        format!("Comment set at {target_desc}")
    };
    Ok(json!({ "content": [{ "type": "text", "text": msg }] }))
}

/// Sets the [`BlockType`] classification for an address range in `args`.
///
/// # Errors
///
/// Returns [`McpError`] if `"data_type"` is unknown or if the region conversion fails.
fn set_data_type_impl(app_state: &mut AppState, args: &Value) -> Result<Value, McpError> {
    let data_type_str = args
        .get("data_type")
        .and_then(|v| v.as_str())
        .ok_or_else(|| make_mcp_error(-32602, "Missing 'data_type'"))?;

    let block_type = match data_type_str {
        "code" => BlockType::Code,
        "byte" => BlockType::DataByte,
        "word" => BlockType::DataWord,
        "address" => BlockType::Address,
        "petscii" => BlockType::PetsciiText,
        "screencode" => BlockType::ScreencodeText,
        "lo_hi_address" => BlockType::LoHiAddress,
        "hi_lo_address" => BlockType::HiLoAddress,
        "lo_hi_word" => BlockType::LoHiWord,
        "hi_lo_word" => BlockType::HiLoWord,
        "external_file" => BlockType::ExternalFile,
        "undefined" => BlockType::Undefined,
        _ => {
            return Err(make_mcp_error(
                -32602,
                format!("Unknown data_type: '{data_type_str}'"),
            ));
        }
    };

    convert_region(app_state, args, block_type)
}

/// Toggles a block splitter at `args["address"]` or `args["offset"]`.
///
/// # Errors
///
/// Returns [`McpError`] if parameters are missing, invalid, or ambiguous across overlays.
fn toggle_splitter_impl(app_state: &mut AppState, args: &Value) -> Result<Value, McpError> {
    let resolved = resolve_mcp_location(
        app_state,
        args,
        OffsetKeyName::Offset,
        ExternalPolicy::Reject,
    )?;
    if resolved.address.is_none() {
        return Err(make_mcp_error(
            -32602,
            format!(
                "Cannot toggle splitter at non-addressable byte offset +${:04X}",
                resolved.offset.unwrap_or(0)
            ),
        ));
    }
    let command = Command::ToggleSplitter {
        location: resolved.location,
    };
    command.apply(app_state);
    app_state.push_command(command);
    let target_desc = resolved.display_label();
    Ok(
        json!({ "content": [{ "type": "text", "text": format!("Splitter toggled at {target_desc}") }] }),
    )
}

/// Extracts parameters for `r2000_set_immediate_format` and applies the immediate operand format.
///
/// # Errors
///
/// Returns [`McpError`] if location, `"format"`, `"target_address"`, or `"offset"` is invalid or
/// ambiguous across overlays.
fn set_immediate_format_mcp_impl(
    app_state: &mut AppState,
    args: &Value,
) -> Result<Value, McpError> {
    let resolved = resolve_mcp_location(
        app_state,
        args,
        OffsetKeyName::FileOffset,
        ExternalPolicy::Reject,
    )?;
    if resolved.address.is_none() {
        return Err(make_mcp_error(
            -32602,
            format!(
                "Cannot set immediate format at non-addressable byte offset +${:04X}",
                resolved.offset.unwrap_or(0)
            ),
        ));
    }
    let format_str = args
        .get("format")
        .or_else(|| args.get("format_type"))
        .and_then(|v| v.as_str())
        .ok_or_else(|| make_mcp_error(-32602, "Missing 'format'"))?;
    let target_address = parse_optional_address_arg(args, "target_address")?;
    let offset = parse_optional_i16_offset(args, "offset")?;
    let radix = parse_optional_radix(args)?.unwrap_or(OffsetRadix::Decimal);

    set_immediate_format_with_offset_at(
        app_state,
        resolved.location,
        resolved.address,
        format_str,
        target_address,
        offset,
        radix,
    )?;

    let target_desc = resolved.display_label();
    Ok(
        json!({ "content": [{ "type": "text", "text": format!("Immediate format set at {target_desc}") }] }),
    )
}

/// Ranks defined symbols at `loc` (`0 = User`, `1 = System`, `2 = Auto`, `3 = unlabelled`)
/// to disambiguate base vs. effective target addresses on immediate byte operators.
#[must_use]
fn immediate_base_symbol_rank(app_state: &AppState, loc: Location, addr: Addr) -> u8 {
    if symbols::has_active_address_offset(
        loc,
        &app_state.labels,
        &app_state.annotations,
        &app_state.address_map,
    ) {
        return 3;
    }
    if let Some(labels) = app_state.labels.get(&loc).filter(|v| !v.is_empty()) {
        return labels
            .iter()
            .map(|l| match l.kind {
                LabelKind::User => 0,
                LabelKind::System => 1,
                LabelKind::Auto => 2,
            })
            .min()
            .unwrap_or(3);
    }
    if !matches!(
        loc,
        Location::External {
            space: ExternalSpace::Isolated(_),
            ..
        }
    ) && app_state
        .address_map
        .region_at_offset(loc.offset().unwrap_or(usize::MAX))
        .is_none()
        && !app_state.excluded_addresses.contains(&addr)
        && app_state
            .system_labels
            .get(&addr)
            .is_some_and(|v| !v.is_empty())
    {
        return 1;
    }
    3
}

/// Reads the immediate operand byte at `loc` after checking that `loc` decodes to a
/// 2-byte [`AddressingMode::Immediate`] instruction within its region span.
fn extract_immediate_operand_byte_at(
    app_state: &AppState,
    loc: Location,
    display_addr: Option<Addr>,
) -> Result<u8, McpError> {
    let addr_desc = display_addr.map_or_else(|| loc.to_string(), |a| format!("${a:04X}"));
    let Some(pc) = loc.offset() else {
        return Err(make_mcp_error(
            -32602,
            format!("Address {addr_desc} is outside loaded binary range"),
        ));
    };
    if app_state.address_map.offset_to_addr(pc).is_none() {
        return Err(make_mcp_error(
            -32602,
            format!("Byte offset +${pc:04X} is inside a non-addressable region"),
        ));
    }
    let span_end = app_state
        .address_map
        .span_end_at(pc, app_state.raw_data.len());
    if pc + 1 >= span_end {
        return Err(make_mcp_error(
            -32602,
            format!("Address {addr_desc} does not have an immediate operand byte"),
        ));
    }
    let opcode_byte = app_state.raw_data[pc];
    let is_immediate = app_state
        .disassembler
        .opcodes
        .get(usize::from(opcode_byte))
        .and_then(|op| op.as_ref())
        .filter(|op| !op.illegal || app_state.settings.use_illegal_opcodes)
        .is_some_and(|op| op.mode == AddressingMode::Immediate);
    if !is_immediate {
        return Err(make_mcp_error(
            -32602,
            format!("Instruction at {addr_desc} does not use Immediate addressing mode"),
        ));
    }
    Ok(app_state.raw_data[pc + 1])
}

/// Sets the [`ImmediateFormat`] (and optional [`SymbolicOffset`]) for the instruction at `loc`.
///
/// # Errors
///
/// Returns [`McpError`] if `format_str` is unknown, if `target_address` is missing for
/// `"low_byte"` or `"high_byte"` formats, or if `offset` does not match the instruction's
/// immediate operand byte.
pub(crate) fn set_immediate_format_with_offset_at(
    app_state: &mut AppState,
    loc: Location,
    display_addr: Option<Addr>,
    format_str: &str,
    target_address: Option<Addr>,
    offset: Option<i16>,
    radix: OffsetRadix,
) -> Result<(), McpError> {
    let normalized_fmt = format_str.to_lowercase();
    let is_byte_operator = match normalized_fmt.as_str() {
        "hex" | "decimal" | "dec" | "binary" | "bin" => false,
        "low_byte" | "low" | "lo" | "high_byte" | "high" | "hi" => true,
        _ => {
            return Err(make_mcp_error(
                -32602,
                format!("Unknown format: {format_str}"),
            ));
        }
    };

    if !is_byte_operator {
        if let Some(non_zero) = offset.filter(|&o| o != 0) {
            return Err(make_mcp_error(
                -32602,
                format!(
                    "Parameter 'offset' ({non_zero}) is only supported for 'low_byte' and 'high_byte' formats"
                ),
            ));
        }
        let format = match normalized_fmt.as_str() {
            "hex" => ImmediateFormat::Hex,
            "decimal" | "dec" => ImmediateFormat::Decimal,
            _ => ImmediateFormat::Binary,
        };
        app_state.apply_immediate_format_at(loc, Some(format));
        return Ok(());
    }

    let is_low = matches!(normalized_fmt.as_str(), "low_byte" | "low" | "lo");
    let raw_target_arg = target_address.ok_or_else(|| {
        make_mcp_error(
            -32602,
            if is_low {
                "Missing 'target_address' parameter for low_byte format"
            } else {
                "Missing 'target_address' parameter for high_byte format"
            },
        )
    })?;

    let extract_byte = |addr: Addr| -> u8 {
        if is_low {
            (addr.0 & 0xFF) as u8
        } else {
            (addr.0 >> 8) as u8
        }
    };
    let addr_desc = display_addr.map_or_else(|| loc.to_string(), |a| format!("${a:04X}"));
    let resolve_base_sym = |base_addr: Addr| -> Result<SymbolicOffsetBase, McpError> {
        let pinned = app_state.annotations.get(loc).and_then(|e| e.target_region);
        match app_state.address_map.resolve_target(
            loc.offset(),
            base_addr,
            pinned,
            app_state.raw_data.len(),
        ) {
            ResolutionTarget::Location(base_loc) => Ok(SymbolicOffsetBase::from_location(base_loc)),
            ResolutionTarget::Ambiguous(spaces) => {
                Err(make_ambiguous_spaces_error(app_state, base_addr, &spaces))
            }
        }
    };

    match offset {
        None | Some(0) => {
            if offset == Some(0) {
                let imm_byte = extract_immediate_operand_byte_at(app_state, loc, display_addr)?;
                let expected = extract_byte(raw_target_arg);
                if expected != imm_byte {
                    return Err(make_mcp_error(
                        -32602,
                        format!(
                            "Immediate byte #${imm_byte:02X} at {addr_desc} does not match {} byte (${expected:02X}) of ${raw_target_arg:04X}",
                            if is_low { "low" } else { "high" }
                        ),
                    ));
                }
            }
            let fmt = if is_low {
                ImmediateFormat::LowByte(raw_target_arg)
            } else {
                ImmediateFormat::HighByte(raw_target_arg)
            };
            app_state.apply_immediate_format_with_offset_at(loc, Some(fmt), None);
            Ok(())
        }
        Some(non_zero_offset) => {
            let imm_byte = extract_immediate_operand_byte_at(app_state, loc, display_addr)?;

            let cand_a = {
                let eff_i32 = i32::from(raw_target_arg.0) + i32::from(non_zero_offset);
                u16::try_from(eff_i32)
                    .ok()
                    .map(|eff| (raw_target_arg, Addr(eff)))
                    .filter(|&(_, eff)| extract_byte(eff) == imm_byte)
            };
            let cand_b = {
                let base_i32 = i32::from(raw_target_arg.0) - i32::from(non_zero_offset);
                u16::try_from(base_i32)
                    .ok()
                    .map(|base| (Addr(base), raw_target_arg))
                    .filter(|&(_, eff)| extract_byte(eff) == imm_byte)
            };

            let (resolved_base, resolved_effective) = match (cand_a, cand_b) {
                (Some(a), None) => a,
                (None, Some(b)) => b,
                (Some(a), Some(b)) => {
                    let loc_a = match resolve_base_sym(a.0) {
                        Ok(SymbolicOffsetBase::Location(l)) => l,
                        _ => app_state.addr_to_location_fallback(a.0),
                    };
                    let loc_b = match resolve_base_sym(b.0) {
                        Ok(SymbolicOffsetBase::Location(l)) => l,
                        _ => app_state.addr_to_location_fallback(b.0),
                    };
                    let rank_a = immediate_base_symbol_rank(app_state, loc_a, a.0);
                    let rank_b = immediate_base_symbol_rank(app_state, loc_b, b.0);
                    if rank_b < rank_a { b } else { a }
                }
                (None, None) => {
                    return Err(make_mcp_error(
                        -32602,
                        format!(
                            "Immediate byte #${imm_byte:02X} at {addr_desc} matches neither ${raw_target_arg:04X} {:+} nor ${raw_target_arg:04X} ({} byte)",
                            non_zero_offset,
                            if is_low { "low" } else { "high" }
                        ),
                    ));
                }
            };

            let base_sym = resolve_base_sym(resolved_base)?;
            let fmt = if is_low {
                ImmediateFormat::LowByte(resolved_effective)
            } else {
                ImmediateFormat::HighByte(resolved_effective)
            };
            let sym = SymbolicOffset {
                base: base_sym,
                offset: non_zero_offset,
                radix,
            };
            app_state.apply_immediate_format_with_offset_at(loc, Some(fmt), Some(sym));
            Ok(())
        }
    }
}

/// Extracts parameters for `r2000_create_project_enum` and creates a project enum.
///
/// # Errors
///
/// Returns [`McpError`] if `"name"` or `"variants"` is missing or invalid.
fn create_project_enum_mcp(app_state: &mut AppState, args: &Value) -> Result<Value, McpError> {
    let enum_name = args
        .get("name")
        .and_then(|v| v.as_str())
        .ok_or_else(|| make_mcp_error(-32602, "Missing 'name'"))?;
    let description = args.get("description").and_then(|v| v.as_str());
    let variants = args
        .get("variants")
        .ok_or_else(|| make_mcp_error(-32602, "Missing 'variants'"))?;

    let trimmed_name = enum_name.trim();
    create_project_enum_impl(app_state, trimmed_name, description, variants)?;

    Ok(
        json!({ "content": [{ "type": "text", "text": format!("Project enum '{trimmed_name}' created successfully.") }] }),
    )
}

/// Creates a new project-specific [`EnumDefinition`] in `app_state.enums`.
///
/// # Errors
///
/// Returns [`McpError`] if `name` fails validation or if `variants_val` is not a string map.
pub(crate) fn create_project_enum_impl(
    app_state: &mut AppState,
    name: &str,
    description: Option<&str>,
    variants_val: &Value,
) -> Result<(), McpError> {
    let name = name.trim();
    if let Err(err_msg) = app_state.validate_new_enum_name(name) {
        return Err(make_mcp_error(
            -32602,
            format!("Invalid enum name: {err_msg}"),
        ));
    }

    let raw_map: BTreeMap<String, String> = serde_json::from_value(variants_val.clone())
        .map_err(|e| make_mcp_error(-32602, format!("Invalid variants parameter: {e}")))?;

    let parsed_variants =
        EnumDefinition::try_parse_variants(raw_map).map_err(|msg| make_mcp_error(-32602, msg))?;

    let definition = EnumDefinition {
        name: name.to_string(),
        description: description.map(String::from),
        variants: parsed_variants,
        source_file: None,
    };

    let command = Command::SetEnumDefinition {
        name: name.to_string(),
        new_definition: Some(definition),
        old_definition: None,
    };

    command.apply(app_state);
    app_state.push_command(command);
    app_state.disassemble();

    Ok(())
}

/// Extracts parameters for `r2000_update_project_enum` and updates a project enum.
///
/// # Errors
///
/// Returns [`McpError`] if `"name"` is missing or if the enum update fails.
fn update_project_enum_mcp(app_state: &mut AppState, args: &Value) -> Result<Value, McpError> {
    let enum_name = args
        .get("name")
        .and_then(|v| v.as_str())
        .ok_or_else(|| make_mcp_error(-32602, "Missing 'name'"))?;
    let new_name = args.get("new_name").and_then(|v| v.as_str());
    let description = args.get("description").and_then(|v| v.as_str());
    let variants = args.get("variants");

    let trimmed_name = enum_name.trim();
    update_project_enum_impl(app_state, trimmed_name, new_name, description, variants)?;

    Ok(
        json!({ "content": [{ "type": "text", "text": format!("Project enum '{trimmed_name}' updated successfully.") }] }),
    )
}

/// Updates or renames an existing project [`EnumDefinition`] and rewrites matching `enum_usage` annotations.
///
/// # Errors
///
/// Returns [`McpError`] if `name` does not exist in `app_state.enums` or if `new_name` is invalid.
pub(crate) fn update_project_enum_impl(
    app_state: &mut AppState,
    name: &str,
    new_name: Option<&str>,
    description: Option<&str>,
    variants_val: Option<&Value>,
) -> Result<(), McpError> {
    let name = name.trim();
    let new_name = new_name.map(str::trim).filter(|s| !s.is_empty());

    let old_definition = app_state.enums.get(name).cloned().ok_or_else(|| {
        make_mcp_error(
            -32602,
            format!("Enum '{name}' not found in project-specific enums"),
        )
    })?;

    if let Some(n) = new_name
        && n != name
        && let Err(err_msg) = app_state.validate_new_enum_name(n)
    {
        return Err(make_mcp_error(
            -32602,
            format!("Invalid new enum name: {err_msg}"),
        ));
    }

    let variants = if let Some(v_val) = variants_val {
        let raw_map: BTreeMap<String, String> = serde_json::from_value(v_val.clone())
            .map_err(|e| make_mcp_error(-32602, format!("Invalid variants parameter: {e}")))?;
        EnumDefinition::try_parse_variants(raw_map).map_err(|msg| make_mcp_error(-32602, msg))?
    } else {
        old_definition.variants.clone()
    };

    let desc = if let Some(d) = description {
        if d.trim().is_empty() {
            None
        } else {
            Some(d.to_string())
        }
    } else {
        old_definition.description.clone()
    };

    let target_name = new_name.unwrap_or(name);
    let updated_def = EnumDefinition {
        name: target_name.to_string(),
        description: desc,
        variants,
        source_file: old_definition.source_file,
    };

    let rename_from = new_name.filter(|&n| n != name).map(|_| name);
    let cmd =
        app_state.create_apply_project_enum_command(target_name, Some(updated_def), rename_from);

    cmd.apply(app_state);
    app_state.push_command(cmd);
    app_state.disassemble();

    Ok(())
}

/// Extracts parameters for `r2000_delete_project_enum` and deletes a project enum.
///
/// # Errors
///
/// Returns [`McpError`] if `"name"` is missing or if enum deletion fails.
fn delete_project_enum_mcp(app_state: &mut AppState, args: &Value) -> Result<Value, McpError> {
    let enum_name = args
        .get("name")
        .and_then(|v| v.as_str())
        .ok_or_else(|| make_mcp_error(-32602, "Missing 'name'"))?;
    let force = args.get("force").and_then(Value::as_bool).unwrap_or(false);

    let trimmed_name = enum_name.trim();
    delete_project_enum_impl(app_state, trimmed_name, force)?;

    Ok(
        json!({ "content": [{ "type": "text", "text": format!("Project enum '{trimmed_name}' deleted successfully.") }] }),
    )
}

/// Deletes a project [`EnumDefinition`] and clears any active `enum_usage` annotations when `force` is `true`.
///
/// # Errors
///
/// Returns [`McpError`] if `name` is not found in `app_state.enums` or if `force` is `false`
/// while the enum is referenced in `app_state.annotations`.
pub(crate) fn delete_project_enum_impl(
    app_state: &mut AppState,
    name: &str,
    force: bool,
) -> Result<(), McpError> {
    let name = name.trim();
    if !app_state.enums.contains_key(name) {
        return Err(make_mcp_error(
            -32602,
            format!("Enum '{name}' not found in project enums"),
        ));
    }

    let usages: Vec<Location> = app_state
        .annotations
        .iter()
        .filter(|(_, entry)| entry.enum_usage.as_deref() == Some(name))
        .map(|(loc, _)| loc)
        .collect();

    if !force && !usages.is_empty() {
        let addresses: Vec<String> = usages
            .iter()
            .map(|&loc| {
                app_state
                    .location_to_addr(loc)
                    .map_or_else(|| loc.to_string(), |a| format!("${a:04X}"))
            })
            .collect();
        return Err(make_mcp_error(
            -32602,
            format!(
                "Cannot delete enum '{name}' because it is currently in use at addresses: {}. Set 'force' to true to override.",
                addresses.join(", ")
            ),
        ));
    }

    let command = app_state.create_apply_project_enum_command(name, None, None);

    command.apply(app_state);
    app_state.push_command(command);
    app_state.disassemble();

    Ok(())
}

/// Applies or clears an enum usage annotation at `args["address"]` or `args["offset"]`.
///
/// # Errors
///
/// Returns [`McpError`] if location is missing/ambiguous, if `"name"` is not a string,
/// or if the requested enum does not exist.
fn apply_enum_usage_impl(app_state: &mut AppState, args: &Value) -> Result<Value, McpError> {
    let resolved = resolve_mcp_location(
        app_state,
        args,
        OffsetKeyName::Offset,
        ExternalPolicy::Reject,
    )?;
    if resolved.address.is_none() {
        return Err(make_mcp_error(
            -32602,
            format!(
                "Cannot set enum usage at non-addressable byte offset +${:04X}",
                resolved.offset.unwrap_or(0)
            ),
        ));
    }
    let name_opt = match args.get("name") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        }
        Some(_) => {
            return Err(make_mcp_error(-32602, "Invalid 'name' (expected a string)"));
        }
    };

    if let Some(ref enum_name) = name_opt
        && app_state.enum_definition(enum_name).is_none()
    {
        return Err(make_mcp_error(
            -32602,
            format!("Enum '{enum_name}' not found in project or system enums"),
        ));
    }

    let command = Command::SetEnumUsage {
        location: resolved.location,
        new_enum: name_opt.clone(),
        old_enum: app_state
            .annotations
            .get(resolved.location)
            .and_then(|e| e.enum_usage.clone()),
    };

    command.apply(app_state);
    app_state.push_command(command);
    app_state.disassemble();

    let target_desc = resolved.display_label();
    Ok(json!({
        "content": [{
            "type": "text",
            "text": if let Some(n) = name_opt {
                format!("Enum '{n}' applied successfully at {target_desc}.")
            } else {
                format!("Enum usage cleared successfully at {target_desc}.")
            }
        }]
    }))
}

/// Parsed optional nullable string JSON parameter.
enum NullableStringArg {
    /// Key was omitted from the JSON object (preserve existing value on updates).
    Absent,
    /// Key was explicitly `null` or whitespace-only (clear value).
    Clear,
    /// Key was a non-empty trimmed string.
    Value(String),
}

impl NullableStringArg {
    /// Resolves this argument against an existing value when updating.
    #[must_use]
    fn apply_to(self, existing: Option<String>) -> Option<String> {
        match self {
            Self::Absent => existing,
            Self::Clear => None,
            Self::Value(value) => Some(value),
        }
    }

    /// Converts this argument into an `Option<String>` when creating a new record.
    #[must_use]
    fn into_option(self) -> Option<String> {
        match self {
            Self::Absent | Self::Clear => None,
            Self::Value(value) => Some(value),
        }
    }
}

/// Parses an optional nullable string parameter ([`NullableStringArg::Absent`] if key is missing,
/// [`NullableStringArg::Clear`] if `null` or whitespace-only, or [`NullableStringArg::Value`]).
fn parse_optional_nullable_string(args: &Value, key: &str) -> Result<NullableStringArg, McpError> {
    let Some(val) = args.get(key) else {
        return Ok(NullableStringArg::Absent);
    };
    match val {
        Value::Null => Ok(NullableStringArg::Clear),
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                Ok(NullableStringArg::Clear)
            } else {
                Ok(NullableStringArg::Value(trimmed.to_string()))
            }
        }
        _ => Err(make_mcp_error(
            -32602,
            format!("Invalid '{key}' (expected a string or null)"),
        )),
    }
}

/// Parses an optional boolean parameter from `args[key]`.
fn parse_optional_bool_arg(args: &Value, key: &str) -> Result<Option<bool>, McpError> {
    let Some(val) = args.get(key).filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    val.as_bool()
        .map(Some)
        .ok_or_else(|| make_mcp_error(-32602, format!("Invalid '{key}' (expected a boolean)")))
}

/// Creates or updates an explicit [`AddressRegion`] via `AppState::create_add_region_command`
/// or `AppState::create_update_region_command`.
///
/// # Errors
///
/// Returns [`McpError`] (`-32602`) on invalid arguments, missing offsets/origin, validation errors,
/// pre-label collisions, or external-space migration conflicts.
fn set_region_impl(app_state: &mut AppState, args: &Value) -> Result<Value, McpError> {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum ParsedRegionKind {
        Relocated,
        NonAddressable,
    }

    let region_id_opt = parse_optional_region_id_arg(args, "region_id")?;
    let existing = match region_id_opt {
        Some(rid) => Some(validate_region_exists(app_state, rid)?.clone()),
        None => None,
    };

    let start_off_opt = parse_optional_usize_arg(args, "start_offset")?;
    let end_off_opt = parse_optional_usize_arg(args, "end_offset")?;
    let kind_arg = match args.get("kind").filter(|v| !v.is_null()) {
        None => None,
        Some(Value::String(s)) => match s.trim().to_ascii_lowercase().as_str() {
            "relocated" => Some(ParsedRegionKind::Relocated),
            "non_addressable" | "nonaddressable" => Some(ParsedRegionKind::NonAddressable),
            other => {
                return Err(make_mcp_error(
                    -32602,
                    format!(
                        "Invalid 'kind' value \"{other}\": expected \"relocated\" or \"non_addressable\""
                    ),
                ));
            }
        },
        Some(_) => {
            return Err(make_mcp_error(
                -32602,
                "Invalid 'kind' (expected \"relocated\" or \"non_addressable\")",
            ));
        }
    };
    let runtime_origin_opt = parse_optional_address_arg(args, "runtime_origin")?;
    let name_opt = parse_optional_nullable_string(args, "name")?;
    let pre_label_opt = parse_optional_nullable_string(args, "pre_label")?;
    let disallow_inward_opt = parse_optional_bool_arg(args, "disallow_inward")?;
    let disallow_outward_opt = parse_optional_bool_arg(args, "disallow_outward")?;

    if kind_arg == Some(ParsedRegionKind::NonAddressable) && runtime_origin_opt.is_some() {
        return Err(make_mcp_error(
            -32602,
            "Cannot specify 'runtime_origin' when kind is 'non_addressable'",
        ));
    }

    let (region, is_update) = if let Some(old) = existing {
        let file_start = start_off_opt.unwrap_or(old.file_start);
        let file_end = end_off_opt.unwrap_or(old.file_end);
        let kind = match (kind_arg, runtime_origin_opt, old.kind) {
            (Some(ParsedRegionKind::NonAddressable), _, _) => RegionKind::NonAddressable,
            (Some(ParsedRegionKind::Relocated) | None, Some(origin), _) => RegionKind::Relocated {
                runtime_origin: origin,
            },
            (Some(ParsedRegionKind::Relocated), None, RegionKind::Relocated { runtime_origin }) => {
                RegionKind::Relocated { runtime_origin }
            }
            (Some(ParsedRegionKind::Relocated), None, RegionKind::NonAddressable) => {
                return Err(make_mcp_error(
                    -32602,
                    "Missing required parameter: 'runtime_origin' when converting to 'relocated'",
                ));
            }
            (None, None, prev_kind) => prev_kind,
        };
        let (disallow_inward, disallow_outward) = if kind == RegionKind::NonAddressable {
            (false, false)
        } else {
            (
                disallow_inward_opt.unwrap_or(old.disallow_inward),
                disallow_outward_opt.unwrap_or(old.disallow_outward),
            )
        };
        let region = AddressRegion {
            id: old.id,
            file_start,
            file_end,
            kind,
            name: name_opt.apply_to(old.name),
            pre_label: pre_label_opt.apply_to(old.pre_label),
            disallow_inward,
            disallow_outward,
        };
        (region, true)
    } else {
        let file_start = start_off_opt
            .ok_or_else(|| make_mcp_error(-32602, "Missing required parameter: 'start_offset'"))?;
        let file_end = end_off_opt
            .ok_or_else(|| make_mcp_error(-32602, "Missing required parameter: 'end_offset'"))?;
        let kind = match kind_arg {
            Some(ParsedRegionKind::NonAddressable) => RegionKind::NonAddressable,
            Some(ParsedRegionKind::Relocated) | None => {
                let runtime_origin = runtime_origin_opt.ok_or_else(|| {
                    make_mcp_error(-32602, "Missing required parameter: 'runtime_origin'")
                })?;
                RegionKind::Relocated { runtime_origin }
            }
        };
        let (disallow_inward, disallow_outward) = if kind == RegionKind::NonAddressable {
            (false, false)
        } else {
            (
                disallow_inward_opt.unwrap_or(false),
                disallow_outward_opt.unwrap_or(false),
            )
        };
        let region = AddressRegion {
            id: app_state.address_map.next_region_id(),
            file_start,
            file_end,
            kind,
            name: name_opt.into_option(),
            pre_label: pre_label_opt.into_option(),
            disallow_inward,
            disallow_outward,
        };
        (region, false)
    };

    let cmd = if is_update {
        app_state
            .create_update_region_command(region.clone())
            .map_err(|err| make_mcp_error(-32602, err.to_string()))?
    } else {
        app_state
            .create_add_region_command(region.clone())
            .map_err(|err| make_mcp_error(-32602, err.to_string()))?
    };

    let _ = app_state.apply_command_with_analysis(cmd);

    let persisted = app_state
        .address_map
        .region_by_id(region.id)
        .unwrap_or(&region);
    let phys_start = app_state.address_map.physical_addr(persisted.file_start);
    let action = if is_update { "updated" } else { "created" };
    let payload = json!({
        "status": action,
        "id": persisted.id.0,
        "file_start": persisted.file_start,
        "file_end": persisted.file_end,
        "physical_start": phys_start.0,
        "kind": match persisted.kind {
            RegionKind::Relocated { .. } => "relocated",
            RegionKind::NonAddressable => "non_addressable",
        },
        "runtime_origin": persisted.runtime_origin().map(|a| a.0),
        "name": persisted.name,
        "pre_label": persisted.pre_label,
        "disallow_inward": persisted.disallow_inward,
        "disallow_outward": persisted.disallow_outward,
    });

    Ok(json!({
        "content": [{
            "type": "text",
            "text": serde_json::to_string_pretty(&payload).unwrap_or_default()
        }]
    }))
}

/// Removes an explicit [`AddressRegion`] by `region_id` and prunes dangling state.
///
/// # Errors
///
/// Returns [`McpError`] (`-32602`) if `region_id` is missing, invalid, or not found.
fn remove_region_impl(app_state: &mut AppState, args: &Value) -> Result<Value, McpError> {
    let rid = parse_optional_region_id_arg(args, "region_id")?
        .ok_or_else(|| make_mcp_error(-32602, "Missing required parameter: 'region_id'"))?;
    let cmd = app_state
        .create_remove_region_command(rid)
        .map_err(|err| make_mcp_error(-32602, err.to_string()))?;

    let _ = app_state.apply_command_with_analysis(cmd);

    Ok(json!({
        "content": [{
            "type": "text",
            "text": format!("Removed address region R{}", rid.0)
        }]
    }))
}

/// Parses `"target_region"` (`null`/omitted/`"clear"`/`"auto"` -> `None`, `"base"` -> `Base`,
/// positive integer or `"R<id>"` -> `Region(RegionId)`).
fn parse_target_space_arg(
    app_state: &AppState,
    args: &Value,
) -> Result<Option<TargetSpace>, McpError> {
    let Some(val) = args.get("target_region").filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    if let Some(s) = val.as_str() {
        let lower = s.trim().to_ascii_lowercase();
        if lower.is_empty() || lower == "clear" || lower == "auto" {
            return Ok(None);
        }
        if lower == "base" {
            return Ok(Some(TargetSpace::Base));
        }
    }
    let Some(rid) = parse_optional_region_id_arg(args, "target_region")? else {
        return Ok(None);
    };
    let region = validate_region_exists(app_state, rid)?;
    if region.kind == RegionKind::NonAddressable {
        return Err(make_mcp_error(
            -32602,
            format!(
                "Cannot pin target_region to non-addressable region R{}",
                rid.0
            ),
        ));
    }
    Ok(Some(TargetSpace::Region(rid)))
}

/// Pins or clears the target address space for an instruction or pointer site.
///
/// # Errors
///
/// Returns [`McpError`] (`-32602`) if the site location is missing/ambiguous/external/non-addressable
/// or if `target_region` is invalid.
fn set_target_region_impl(app_state: &mut AppState, args: &Value) -> Result<Value, McpError> {
    let resolved = resolve_mcp_location(
        app_state,
        args,
        OffsetKeyName::Offset,
        ExternalPolicy::Reject,
    )?;
    let target = parse_target_space_arg(app_state, args)?;
    app_state
        .validate_target_region_pin(resolved.location, target)
        .map_err(|msg| make_mcp_error(-32602, msg))?;
    let cmd = app_state.create_set_target_region_command(resolved.location, target);
    let _ = app_state.apply_command_with_analysis(cmd);

    let site_desc = resolved.display_label();
    let msg = match target {
        Some(TargetSpace::Base) => format!("Pinned target region at {site_desc} to Base Space"),
        Some(TargetSpace::Region(rid)) => {
            format!("Pinned target region at {site_desc} to R{}", rid.0)
        }
        None => format!("Cleared target region pin at {site_desc}"),
    };
    Ok(json!({ "content": [{ "type": "text", "text": msg }] }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::tools::common::make_app_state;
    use crate::state::{Label, LabelKind, LabelType, RegionId};

    #[test]
    fn test_r2000_set_label_name_applies_command() {
        let mut app_state = make_app_state(0x1000, 256);
        let args = json!({ "address": 0x1000, "name": "main_entry" });
        let res = set_label_name_impl(&mut app_state, &args).expect("Label set should succeed");
        assert!(
            res["content"][0]["text"]
                .as_str()
                .expect("tool content text should be string")
                .contains("Label set at $1000")
        );
        assert!(app_state.undo_stack.can_undo());
        assert_eq!(
            app_state
                .labels
                .get(&Location::Offset(0))
                .expect("label at $1000 should exist")[0]
                .name,
            "main_entry"
        );
    }

    #[test]
    fn test_r2000_set_label_name_remove() {
        let mut app_state = make_app_state(0x1000, 256);
        let args_add = json!({ "address": 0x1000, "name": "main_entry" });
        set_label_name_impl(&mut app_state, &args_add).expect("set_label_name add should succeed");

        let args_rem = json!({ "address": 0x1000, "name": "" });
        set_label_name_impl(&mut app_state, &args_rem)
            .expect("set_label_name clear should succeed");
        assert!(
            app_state
                .labels
                .get(&Location::Offset(0))
                .is_none_or(Vec::is_empty)
        );
    }

    #[test]
    fn test_r2000_set_comment_line_and_side() {
        let mut app_state = make_app_state(0x1000, 256);
        let args_line = json!({ "address": 0x1000, "comment": "Header comment", "type": "line" });
        set_comment_impl(&mut app_state, &args_line).expect("set_comment line should succeed");

        let args_side = json!({ "address": 0x1000, "comment": "Inline comment", "type": "side" });
        set_comment_impl(&mut app_state, &args_side).expect("set_comment side should succeed");

        let annotation = app_state
            .annotations
            .get(Location::Offset(0))
            .expect("annotation at $1000 should exist");
        assert_eq!(
            annotation.user_line_comment.as_deref(),
            Some("Header comment")
        );
        assert_eq!(
            annotation.user_side_comment.as_deref(),
            Some("Inline comment")
        );
    }

    #[test]
    fn test_r2000_set_comment_remove() {
        let mut app_state = make_app_state(0x1000, 256);

        // 1. Remove side comment via empty string ""
        set_comment_impl(
            &mut app_state,
            &json!({ "address": 0x1000, "comment": "Inline comment", "type": "side" }),
        )
        .expect("set_comment side call should succeed");
        let res_empty = set_comment_impl(
            &mut app_state,
            &json!({ "address": 0x1000, "comment": "", "type": "side" }),
        )
        .expect("set_comment side call should succeed");
        assert!(
            res_empty["content"][0]["text"]
                .as_str()
                .expect("tool content text should be string")
                .contains("Comment removed at $1000")
        );
        assert!(app_state.annotations.get(Location::Offset(0)).is_none());
        assert_eq!(app_state.disassembly[0].comment, "");

        // 2. Remove side comment via whitespace-only string "   "
        set_comment_impl(
            &mut app_state,
            &json!({ "address": 0x1000, "comment": "Inline comment", "type": "side" }),
        )
        .expect("set_comment side call should succeed");
        let res_ws = set_comment_impl(
            &mut app_state,
            &json!({ "address": 0x1000, "comment": "   ", "type": "side" }),
        )
        .expect("set_comment side call should succeed");
        assert!(
            res_ws["content"][0]["text"]
                .as_str()
                .expect("tool content text should be string")
                .contains("Comment removed at $1000")
        );
        assert!(app_state.annotations.get(Location::Offset(0)).is_none());
        assert_eq!(app_state.disassembly[0].comment, "");

        // 3. Remove line comment by omitting 'comment'
        set_comment_impl(
            &mut app_state,
            &json!({ "address": 0x1000, "comment": "Header comment", "type": "line" }),
        )
        .expect("set_comment line call should succeed");
        let res_omit = set_comment_impl(
            &mut app_state,
            &json!({ "address": 0x1000, "type": "line" }),
        )
        .expect("set_comment line call should succeed");
        assert!(
            res_omit["content"][0]["text"]
                .as_str()
                .expect("tool content text should be string")
                .contains("Comment removed at $1000")
        );
        assert!(app_state.annotations.get(Location::Offset(0)).is_none());
        assert_eq!(app_state.disassembly[0].line_comment, None);

        // 4. Reject legacy 'text' parameter and non-string 'comment'
        assert!(
            set_comment_impl(
                &mut app_state,
                &json!({ "address": 0x1000, "text": "hello", "type": "side" })
            )
            .is_err()
        );
        assert!(
            set_comment_impl(
                &mut app_state,
                &json!({ "address": 0x1000, "comment": 123, "type": "side" })
            )
            .is_err()
        );
    }

    #[test]
    fn test_r2000_set_data_type_range() {
        let mut app_state = make_app_state(0x2000, 256);
        let args = json!({
            "start_address": 0x2000,
            "end_address": 0x200F,
            "data_type": "byte"
        });
        set_data_type_impl(&mut app_state, &args).expect("Data type set should succeed");
        assert_eq!(&app_state.block_types[0..16], &[BlockType::DataByte; 16]);
    }

    #[test]
    fn test_r2000_disassemble_in_modification_tools() {
        let mut app_state = make_app_state(0x1000, 256);
        // NOP ($EA), RTS ($60) at $1000..$1002
        app_state.raw_data[0] = 0xEA;
        app_state.raw_data[1] = 0x60;
        app_state.block_types[0] = BlockType::Undefined;
        app_state.block_types[1] = BlockType::Undefined;
        app_state.labels.insert(
            Location::Offset(0x50),
            vec![Label {
                name: "a1050".to_string(),
                label_type: LabelType::AbsoluteAddress,
                kind: LabelKind::Auto,
            }],
        );

        let args = json!({ "address": 0x1000 });
        let res = handle_call("r2000_disassemble", &args, &mut app_state)
            .expect("Tool call should match")
            .expect("Disassemble should succeed");
        assert!(
            res["content"][0]["text"]
                .as_str()
                .expect("tool content text should be string")
                .contains("Disassembled successfully")
        );
        assert_eq!(app_state.block_types[0], BlockType::Code);
        assert!(!app_state.labels.contains_key(&Location::Offset(0x50)));

        // Undoing r2000_disassemble must restore both Undefined block types and pre-existing auto labels.
        let mut stack = mem::take(&mut app_state.undo_stack);
        stack.undo(&mut app_state);
        app_state.undo_stack = stack;
        assert_eq!(app_state.block_types[0], BlockType::Undefined);
        assert!(app_state.labels.contains_key(&Location::Offset(0x50)));

        // Test out of bounds address
        let invalid_args = json!({ "address": 0x3000 });
        let err = handle_call("r2000_disassemble", &invalid_args, &mut app_state)
            .expect("Tool call should match")
            .expect_err("Out of bounds address should fail");
        assert_eq!(err.code, -32602);
        assert!(err.message.contains("out of bounds"));
    }

    #[test]
    fn test_r2000_set_immediate_format_validates_target_address() {
        let mut app_state = make_app_state(0x1000, 16);
        let err = set_immediate_format_mcp_impl(
            &mut app_state,
            &json!({
                "address": 0x1000,
                "format": "low_byte",
                "target_address": "$ZZZZ"
            }),
        )
        .expect_err("invalid target_address must report invalid format error");
        assert!(
            err.message
                .contains("Invalid address format for 'target_address'")
        );
    }

    #[test]
    fn test_project_enum_rename_and_force_delete_keep_enum_usage_consistent() {
        let mut app_state = make_app_state(0x1000, 16);
        create_project_enum_mcp(
            &mut app_state,
            &json!({
                "name": "game_state",
                "variants": { "0": "INIT", "1": "RUN" }
            }),
        )
        .expect("create enum should succeed");

        apply_enum_usage_impl(
            &mut app_state,
            &json!({ "address": 0x1000, "name": "game_state" }),
        )
        .expect("apply existing enum should succeed");

        // Reject applying an unknown enum name.
        assert!(
            apply_enum_usage_impl(
                &mut app_state,
                &json!({ "address": 0x1000, "name": "nonexistent_enum" }),
            )
            .is_err()
        );

        // Renaming the enum must update the annotation at $1000.
        update_project_enum_mcp(
            &mut app_state,
            &json!({ "name": "game_state", "new_name": "mode_state" }),
        )
        .expect("rename enum should succeed");
        assert_eq!(
            app_state
                .annotations
                .get(Location::Offset(0))
                .and_then(|e| e.enum_usage.as_deref()),
            Some("mode_state")
        );

        // Force-deleting the enum must clear the dangling `enum_usage` annotation.
        delete_project_enum_mcp(
            &mut app_state,
            &json!({ "name": "mode_state", "force": true }),
        )
        .expect("force delete enum should succeed");
        assert!(
            app_state
                .annotations
                .get(Location::Offset(0))
                .and_then(|e| e.enum_usage.as_deref())
                .is_none()
        );
    }

    #[test]
    fn test_r2000_set_symbolic_offset_single_range_negative_i64_and_clear() {
        let mut app_state = make_app_state(0x1000, 0x41);
        // $1000: STA $FC (85 FC)
        app_state.raw_data[0x00] = 0x85;
        app_state.raw_data[0x01] = 0xFC;
        // $1002: LDA $102F,X (BD 2F 10)
        app_state.raw_data[0x02] = 0xBD;
        app_state.raw_data[0x03] = 0x2F;
        app_state.raw_data[0x04] = 0x10;
        // $1010..=$1013: 2-pair LoHiAddress RTS table ($102F, $1034)
        app_state.raw_data[0x10] = 0x2F;
        app_state.raw_data[0x11] = 0x34;
        app_state.raw_data[0x12] = 0x10;
        app_state.raw_data[0x13] = 0x10;
        for b in &mut app_state.block_types[0x10..=0x13] {
            *b = BlockType::LoHiAddress;
        }
        // $1020..=$1023: struct region
        for b in &mut app_state.block_types[0x20..=0x23] {
            *b = BlockType::DataByte;
        }
        // $1030 & $1035: subroutines
        app_state.raw_data[0x30] = 0x60;
        app_state.raw_data[0x35] = 0x60;

        for (addr, name) in [
            (Addr(0x00FB), "zp_ptr"),
            (Addr(0x1020), "player"),
            (Addr(0x1030), "sub_a"),
            (Addr(0x1035), "sub_b"),
        ] {
            let loc = app_state.addr_to_location_fallback(addr);
            app_state.labels.insert(
                loc,
                vec![Label {
                    name: name.to_string(),
                    label_type: LabelType::UserDefined,
                    kind: LabelKind::User,
                }],
            );
        }
        app_state.perform_analysis();

        // Verify `tools/list` deserializes cleanly into `rmcp::model::ListToolsResult` (HTTP transport).
        let mut view_state = common::make_view_state();
        let list_resp =
            handler::handle_method("tools/list", &Value::Null, &mut app_state, &mut view_state);
        serde_json::from_value::<ListToolsResult>(list_resp.result.expect("tools/list result"))
            .expect("updated MCP schemas must deserialize into rmcp::model::ListToolsResult");

        // 1. External `scope: "auto"` with integer `base` (251 = $00FB) sets Tier 2 `address_offset`.
        handle_call(
            "r2000_set_symbolic_offset",
            &json!({ "address": 0x00FC, "base": 251 }),
            &mut app_state,
        )
        .expect("tool matched")
        .expect("external auto Tier 2 offset should succeed");

        assert_eq!(
            app_state
                .annotations
                .get(Location::external_base(Addr(0x00FC)))
                .and_then(|e| e.address_offset),
            Some(SymbolicOffset {
                base: SymbolicOffsetBase::Location(Location::external_base(Addr(0x00FB))),
                offset: 1,
                radix: OffsetRadix::Decimal,
            })
        );
        let line_1000 = app_state
            .disassembly
            .iter()
            .find(|l| l.address == Addr(0x1000) && !l.bytes.is_empty())
            .expect("STA $FC line");
        assert_eq!(line_1000.operand, "zp_ptr + 1");

        // 2. Single instruction negative `i64` offset sets Tier 1 `operand_offset` (`sub_a - 1`).
        handle_call(
            "r2000_set_symbolic_offset",
            &json!({ "address": 0x1002, "offset": -1 }),
            &mut app_state,
        )
        .expect("tool matched")
        .expect("negative i64 operand offset should succeed");

        assert_eq!(
            app_state
                .annotations
                .get(Location::Offset(2))
                .and_then(|e| e.operand_offset),
            Some(SymbolicOffset {
                base: SymbolicOffsetBase::Location(Location::Offset(0x30)),
                offset: -1,
                radix: OffsetRadix::Decimal,
            })
        );
        let line_1002 = app_state
            .disassembly
            .iter()
            .find(|l| l.address == Addr(0x1002) && !l.bytes.is_empty())
            .expect("LDA $102F,X line");
        assert_eq!(line_1002.operand, "sub_a - 1,x");

        // 3. Split table range sets Tier 1 `operand_offset` on canonical pair addresses $1010 and $1011 only.
        handle_call(
            "r2000_set_symbolic_offset",
            &json!({ "start_address": "$1010", "end_address": "$1013", "offset": -1 }),
            &mut app_state,
        )
        .expect("tool matched")
        .expect("split table range offset should succeed");

        assert_eq!(
            app_state
                .annotations
                .get(Location::Offset(0x10))
                .and_then(|e| e.operand_offset),
            Some(SymbolicOffset {
                base: SymbolicOffsetBase::Location(Location::Offset(0x30)),
                offset: -1,
                radix: OffsetRadix::Decimal,
            })
        );
        assert_eq!(
            app_state
                .annotations
                .get(Location::Offset(0x11))
                .and_then(|e| e.operand_offset),
            Some(SymbolicOffset {
                base: SymbolicOffsetBase::Location(Location::Offset(0x35)),
                offset: -1,
                radix: OffsetRadix::Decimal,
            })
        );
        assert!(
            app_state
                .annotations
                .get(Location::Offset(0x12))
                .and_then(|e| e.operand_offset)
                .is_none()
        );
        assert!(
            app_state
                .annotations
                .get(Location::Offset(0x13))
                .and_then(|e| e.operand_offset)
                .is_none()
        );
        let line_1010 = app_state
            .disassembly
            .iter()
            .find(|l| l.address == Addr(0x1010) && !l.bytes.is_empty())
            .expect("LoHi low row");
        assert_eq!(line_1010.operand, "<(sub_a - 1), <(sub_b - 1)");

        // 4. Struct range skipping `addr == base` keeps `"player"` at $1020 and sets `player + $1..$3`.
        handle_call(
            "r2000_set_symbolic_offset",
            &json!({
                "start_address": 0x1020,
                "end_address": 0x1023,
                "base": "player",
                "scope": "address",
                "radix": "hex"
            }),
            &mut app_state,
        )
        .expect("tool matched")
        .expect("struct range should succeed");

        assert!(
            app_state
                .annotations
                .get(Location::Offset(0x20))
                .and_then(|e| e.address_offset)
                .is_none()
        );
        assert_eq!(
            app_state
                .labels
                .get(&Location::Offset(0x20))
                .expect("label at $1020 should exist")[0]
                .name,
            "player"
        );
        for disp in 1i16..=3 {
            let field_loc = Location::Offset(0x20 + usize::from(disp as u16));
            assert_eq!(
                app_state
                    .annotations
                    .get(field_loc)
                    .and_then(|e| e.address_offset),
                Some(SymbolicOffset {
                    base: SymbolicOffsetBase::Location(Location::Offset(0x20)),
                    offset: disp,
                    radix: OffsetRadix::Hex,
                })
            );
        }

        // 5. Clearing via `offset: 0` (Tier 1) and `expression: ""` (Tier 2), plus Undo/Redo roundtrip.
        handle_call(
            "r2000_set_symbolic_offset",
            &json!({ "address": 0x1002, "offset": 0 }),
            &mut app_state,
        )
        .expect("tool matched")
        .expect("clear Tier 1 should succeed");
        assert!(
            app_state
                .annotations
                .get(Location::Offset(2))
                .and_then(|e| e.operand_offset)
                .is_none()
        );

        handle_call(
            "r2000_set_symbolic_offset",
            &json!({ "address": 0x00FC, "expression": "" }),
            &mut app_state,
        )
        .expect("tool matched")
        .expect("clear Tier 2 should succeed");
        assert!(
            app_state
                .annotations
                .get(Location::external_base(Addr(0x00FC)))
                .and_then(|e| e.address_offset)
                .is_none()
        );

        app_state.undo_last_command();
        assert_eq!(
            app_state
                .annotations
                .get(Location::external_base(Addr(0x00FC)))
                .and_then(|e| e.address_offset)
                .map(|s| s.offset),
            Some(1)
        );
        app_state.undo_last_command();
        assert_eq!(
            app_state
                .annotations
                .get(Location::Offset(2))
                .and_then(|e| e.operand_offset)
                .map(|s| s.offset),
            Some(-1)
        );

        app_state.redo_last_command();
        app_state.redo_last_command();
        assert!(
            app_state
                .annotations
                .get(Location::Offset(2))
                .and_then(|e| e.operand_offset)
                .is_none()
        );
        assert!(
            app_state
                .annotations
                .get(Location::external_base(Addr(0x00FC)))
                .and_then(|e| e.address_offset)
                .is_none()
        );
    }

    #[test]
    fn test_r2000_set_symbolic_offset_validation_errors() {
        let mut app_state = make_app_state(0x1000, 16);
        // $1000: LDA $FF,X (B5 FF, 2-byte ZeroPageX)
        app_state.raw_data[0] = 0xB5;
        app_state.raw_data[1] = 0xFF;
        app_state.labels.insert(
            Location::external_base(Addr(0x00FB)),
            vec![Label {
                name: "zp_ptr".to_string(),
                label_type: LabelType::UserDefined,
                kind: LabelKind::User,
            }],
        );
        app_state.disassemble();

        let invalid_cases = [
            // (a) neither `address` nor `start_address`/`end_address`
            json!({ "offset": 1 }),
            // (b) both `address` and `start_address`/`end_address`
            json!({ "address": 0x1000, "start_address": 0x1000, "end_address": 0x1002, "offset": 1 }),
            json!({ "address": 0x1000, "start_address": 0x1000, "offset": 1 }),
            // (c) missing `expression`/`base`/`offset` or conflicting `expression` + `offset`
            json!({ "address": 0x00FC }),
            json!({ "address": 0x00FC, "expression": "zp_ptr + 1", "offset": 1 }),
            // (d) `i16` overflow (`offset: 100000` and `-100000`)
            json!({ "address": 0x00FC, "offset": 100_000 }),
            json!({ "address": 0x00FC, "offset": -100_000 }),
            // (e) 16-bit non-wrapping wraparound (`$0000 - 1` at `$FFFF`, `$FFFF + 1` at `$0000`)
            json!({ "address": 0xFFFF, "expression": "$0000 - 1", "scope": "address" }),
            json!({ "address": 0x0000, "expression": "$FFFF + 1", "scope": "address" }),
            // (f) expression mismatch (`zp_ptr + 5` evaluates to `$0100`, expected `$00FC`)
            json!({ "address": 0x00FC, "expression": "zp_ptr + 5" }),
            // (g) 2-byte ZP instruction `LDA $FF,X` (`B5 FF`) with `base: 0x0100` (`> $00FF`)
            json!({ "address": 0x1000, "base": 0x0100 }),
            // (h) invalid `scope`, `radix`, `base` bounds/types, non-integer `offset`, and `operand` bounds
            json!({ "address": 0x00FC, "offset": 1, "scope": "global" }),
            json!({ "address": 0x00FC, "offset": 1, "scope": 123 }),
            json!({ "address": 0x00FC, "offset": 1, "radix": "binary" }),
            json!({ "address": 0x00FC, "offset": 1, "radix": 16 }),
            json!({ "address": 0x00FC, "base": -1 }),
            json!({ "address": 0x00FC, "base": 70_000 }),
            json!({ "address": 0x00FC, "base": "   " }),
            json!({ "address": 0x00FC, "base": "zp_ptr + 1" }),
            json!({ "address": 0x00FC, "base": true }),
            json!({ "address": 0x00FC, "offset": "bad" }),
            json!({ "address": 0x00FC, "offset": 1, "scope": "operand" }),
            json!({ "address": 0x1005, "offset": 1, "scope": "operand" }),
        ];

        for bad_args in invalid_cases {
            let err = handle_call("r2000_set_symbolic_offset", &bad_args, &mut app_state)
                .expect("tool matched")
                .expect_err(&format!("expected validation failure for {bad_args}"));
            assert_eq!(err.code, -32602, "unexpected code for {bad_args}: {err:?}");
        }
        assert!(app_state.annotations.is_empty());
    }

    #[test]
    fn test_r2000_set_label_name_symbolic_expression_routing_and_mutual_exclusion() {
        let mut app_state = make_app_state(0x1000, 16);
        // $1000: STA $FC (85 FC)
        app_state.raw_data[0] = 0x85;
        app_state.raw_data[1] = 0xFC;
        app_state.labels.insert(
            Location::external_base(Addr(0x00FB)),
            vec![Label {
                name: "zp_ptr".to_string(),
                label_type: LabelType::UserDefined,
                kind: LabelKind::User,
            }],
        );
        app_state.perform_analysis();

        // 1. Set plain User label `"temp_fc"` at `$00FC`.
        set_label_name_impl(
            &mut app_state,
            &json!({ "address": 0x00FC, "name": "temp_fc" }),
        )
        .expect("set temp_fc");
        assert_eq!(
            app_state
                .labels
                .get(&Location::external_base(Addr(0x00FC)))
                .expect("label at $00FC should exist")[0]
                .name,
            "temp_fc"
        );

        // 2. `"zp_ptr + 1"` removes `"temp_fc"` (`User`) and sets Tier 2 `address_offset`.
        set_label_name_impl(
            &mut app_state,
            &json!({ "address": 0x00FC, "name": "zp_ptr + 1" }),
        )
        .expect("set zp_ptr + 1");
        assert!(
            !app_state
                .labels
                .contains_key(&Location::external_base(Addr(0x00FC)))
        );
        assert_eq!(
            app_state
                .annotations
                .get(Location::external_base(Addr(0x00FC)))
                .and_then(|e| e.address_offset),
            Some(SymbolicOffset {
                base: SymbolicOffsetBase::Location(Location::external_base(Addr(0x00FB))),
                offset: 1,
                radix: OffsetRadix::Decimal,
            })
        );

        // 3. Invalid `"zp_ptr + 99"` returns `Err(McpError)` and leaves `zp_ptr + 1` untouched.
        let bad_err = set_label_name_impl(
            &mut app_state,
            &json!({ "address": 0x00FC, "name": "zp_ptr + 99" }),
        )
        .expect_err("mismatched expression must fail");
        assert_eq!(bad_err.code, -32602);
        assert_eq!(
            app_state
                .annotations
                .get(Location::external_base(Addr(0x00FC)))
                .and_then(|e| e.address_offset)
                .map(|s| s.offset),
            Some(1)
        );

        // 4. `"plain_fc"` clears `address_offset` and sets `User` label `"plain_fc"`.
        set_label_name_impl(
            &mut app_state,
            &json!({ "address": 0x00FC, "name": "plain_fc" }),
        )
        .expect("set plain_fc");
        assert!(
            app_state
                .annotations
                .get(Location::external_base(Addr(0x00FC)))
                .and_then(|e| e.address_offset)
                .is_none()
        );
        assert_eq!(
            app_state
                .labels
                .get(&Location::external_base(Addr(0x00FC)))
                .expect("label at $00FC should exist")[0]
                .name,
            "plain_fc"
        );

        // 5. Setting `"zp_ptr + 1"` again and then `""` clears `address_offset` too.
        set_label_name_impl(
            &mut app_state,
            &json!({ "address": 0x00FC, "name": "zp_ptr + 1" }),
        )
        .expect("re-set zp_ptr + 1");
        set_label_name_impl(&mut app_state, &json!({ "address": 0x00FC, "name": "" }))
            .expect("clear empty string");
        assert!(
            app_state
                .annotations
                .get(Location::external_base(Addr(0x00FC)))
                .and_then(|e| e.address_offset)
                .is_none()
        );
    }

    #[test]
    fn test_r2000_set_immediate_format_with_offset_base_or_effective_and_stale_cleanup() {
        let imm_schema = tool_schemas()
            .into_iter()
            .find(|s| s["name"] == "r2000_set_immediate_format")
            .expect("r2000_set_immediate_format schema");
        assert!(
            imm_schema["inputSchema"]["properties"]["radix"].is_object(),
            "r2000_set_immediate_format schema must expose optional 'radix' property"
        );

        let mut app_state = make_app_state(0x1000, 16);
        // $1000: LDA #$FF, $1002: LDY #$C0, $1004: LDX #$C1, $1006: LDA #$FF, $1008: RTS
        app_state.raw_data[0..9]
            .copy_from_slice(&[0xA9, 0xFF, 0xA0, 0xC0, 0xA2, 0xC1, 0xA9, 0xFF, 0x60]);
        app_state.load_system_assets();
        app_state.insert_typed_user_labels(&[
            (0xC100, "sub_C100", LabelType::Subroutine),
            (0xC105, "sub_C105", LabelType::Subroutine),
        ]);
        app_state.perform_analysis();

        // 1. Base address form (`target_address: 0xC100, offset: -1`) -> `LowByte($C0FF)` + `sub_C100 - 1`.
        set_immediate_format_mcp_impl(
            &mut app_state,
            &json!({
                "address": 0x1000,
                "format_type": "low_byte",
                "target_address": 0xC100,
                "offset": -1
            }),
        )
        .expect("base address low_byte with offset -1 should succeed");

        assert_eq!(
            app_state
                .annotations
                .get(Location::Offset(0))
                .and_then(|e| e.immediate_format),
            Some(ImmediateFormat::LowByte(Addr(0xC0FF)))
        );
        assert_eq!(
            app_state
                .annotations
                .get(Location::Offset(0))
                .and_then(|e| e.operand_offset),
            Some(SymbolicOffset {
                base: SymbolicOffsetBase::Location(Location::external_base(Addr(0xC100))),
                offset: -1,
                radix: OffsetRadix::Decimal,
            })
        );
        let line_1000 = app_state
            .disassembly
            .iter()
            .find(|l| l.address == Addr(0x1000) && !l.bytes.is_empty())
            .expect("LDA #$FF line");
        assert_eq!(line_1000.operand, "#<(sub_C100 - 1)");

        // 2. Raw effective address form (`target_address: 0xC0FF, offset: -1`) -> `HighByte($C0FF)` + `sub_C100 - 1`.
        set_immediate_format_mcp_impl(
            &mut app_state,
            &json!({
                "address": 0x1002,
                "format_type": "high_byte",
                "target_address": 0xC0FF,
                "offset": -1
            }),
        )
        .expect("raw effective high_byte with offset -1 should succeed");

        assert_eq!(
            app_state
                .annotations
                .get(Location::Offset(2))
                .and_then(|e| e.immediate_format),
            Some(ImmediateFormat::HighByte(Addr(0xC0FF)))
        );
        assert_eq!(
            app_state
                .annotations
                .get(Location::Offset(2))
                .and_then(|e| e.operand_offset),
            Some(SymbolicOffset {
                base: SymbolicOffsetBase::Location(Location::external_base(Addr(0xC100))),
                offset: -1,
                radix: OffsetRadix::Decimal,
            })
        );
        let line_1002 = app_state
            .disassembly
            .iter()
            .find(|l| l.address == Addr(0x1002) && !l.bytes.is_empty())
            .expect("LDY #$C0 line");
        assert_eq!(line_1002.operand, "#>(sub_C100 - 1)");

        // Same-page `high_byte` with canonical `"format"` key and `"radix": "hex"`.
        set_immediate_format_mcp_impl(
            &mut app_state,
            &json!({
                "address": 0x1004,
                "format": "high_byte",
                "target_address": 0xC104,
                "offset": -1,
                "radix": "hex"
            }),
        )
        .expect("same-page raw effective high_byte with hex radix should resolve sub_C105");
        assert_eq!(
            app_state
                .annotations
                .get(Location::Offset(4))
                .and_then(|e| e.operand_offset)
                .map(|s| s.radix),
            Some(OffsetRadix::Hex)
        );
        let line_1004 = app_state
            .disassembly
            .iter()
            .find(|l| l.address == Addr(0x1004) && !l.bytes.is_empty())
            .expect("LDX #$C1 line");
        assert_eq!(line_1004.operand, "#>(sub_C105 - $1)");

        // Unreferenced `system_labels` disambiguation: `LDA #$FF` with `target_address: 0xFFD1, offset: -1`
        // ranks `$FFD2` (`KERNAL_CHROUT` in `system_labels`) above unlabelled `$FFD1`.
        assert!(
            !app_state
                .labels
                .contains_key(&Location::external_base(Addr(0xFFD2)))
        );
        set_immediate_format_mcp_impl(
            &mut app_state,
            &json!({
                "address": 0x1006,
                "format": "high_byte",
                "target_address": 0xFFD1,
                "offset": -1
            }),
        )
        .expect("high_byte should disambiguate unreferenced KERNAL_CHROUT in system_labels");
        let line_1006 = app_state
            .disassembly
            .iter()
            .find(|l| l.address == Addr(0x1006) && !l.bytes.is_empty())
            .expect("LDA #$FF line");
        assert_eq!(line_1006.operand, "#>(KERNAL_CHROUT - 1)");

        // 3. Validation errors: byte mismatch, non-zero offset on literal formats, offset: 0 mismatch, non-Immediate opcode.
        for bad_imm in [
            json!({ "address": 0x1000, "format": "low_byte", "target_address": 0xC100, "offset": -2 }),
            json!({ "address": 0x1000, "format": "hex", "offset": 1 }),
            json!({ "address": 0x1000, "format": "decimal", "offset": -1 }),
            json!({ "address": 0x1000, "format": "binary", "offset": 1 }),
            json!({ "address": 0x1000, "format": "low_byte", "target_address": 0xC100, "offset": 0 }),
            json!({ "address": 0x1008, "format": "low_byte", "target_address": 0xC100, "offset": -1 }),
        ] {
            let err = set_immediate_format_mcp_impl(&mut app_state, &bad_imm).expect_err(&format!(
                "expected immediate validation error for {bad_imm}"
            ));
            assert_eq!(err.code, -32602);
        }

        // 4. Stale cleanup & Undo: switching to `"hex"` clears stale `operand_offset` in one undoable batch.
        set_immediate_format_mcp_impl(
            &mut app_state,
            &json!({ "address": 0x1000, "format_type": "hex" }),
        )
        .expect("switching to hex should succeed");
        assert_eq!(
            app_state
                .annotations
                .get(Location::Offset(0))
                .and_then(|e| e.immediate_format),
            Some(ImmediateFormat::Hex)
        );
        assert!(
            app_state
                .annotations
                .get(Location::Offset(0))
                .and_then(|e| e.operand_offset)
                .is_none()
        );

        app_state.undo_last_command();
        let restored_1000 = app_state
            .disassembly
            .iter()
            .find(|l| l.address == Addr(0x1000) && !l.bytes.is_empty())
            .expect("restored LDA #$FF line");
        assert_eq!(restored_1000.operand, "#<(sub_C100 - 1)");

        // Omitting `offset` on `high_byte` also clears stale `operand_offset` at $1002.
        set_immediate_format_mcp_impl(
            &mut app_state,
            &json!({
                "address": 0x1002,
                "format": "high_byte",
                "target_address": 0xC0FF
            }),
        )
        .expect("high_byte without offset should clear stale operand_offset");
        assert!(
            app_state
                .annotations
                .get(Location::Offset(2))
                .and_then(|e| e.operand_offset)
                .is_none()
        );
    }

    #[test]
    fn test_r2000_set_label_name_rejects_corrupt_plain_label_syntax() {
        let mut app_state = make_app_state(0x1000, 16);

        for bad_name in [
            "(foo)",
            "foo:bar",
            "a..b",
            "123",
            "foo!bar",
            "my label",
            "$0400",
            ".dot_global",
            "@at_global",
        ] {
            let err = set_label_name_impl(
                &mut app_state,
                &json!({ "address": 0x1000, "name": bad_name }),
            )
            .expect_err(&format!(
                "corrupt plain label '{bad_name}' must be rejected"
            ));
            assert_eq!(err.code, -32602);
            assert!(
                !app_state.labels.contains_key(&Location::Offset(0)),
                "rejected label '{bad_name}' must not be inserted"
            );
        }

        // Valid identifiers and empty string clear continue to work cleanly
        set_label_name_impl(
            &mut app_state,
            &json!({ "address": 0x1000, "name": "_valid_ident_1" }),
        )
        .expect("valid identifier should succeed");
        assert_eq!(
            app_state
                .labels
                .get(&Location::Offset(0))
                .expect("label at $1000 should exist")[0]
                .name,
            "_valid_ident_1"
        );

        set_label_name_impl(&mut app_state, &json!({ "address": 0x1000, "name": "" }))
            .expect("empty string clear should succeed");
        assert!(!app_state.labels.contains_key(&Location::Offset(0)));
    }

    #[test]
    fn test_r2000_set_symbolic_offset_nested_parens_clear_and_unbalanced_rejection() {
        let mut app_state = make_app_state(0x1000, 0x40);
        // $1010..=$1013: 2-pair LoHiAddress table ($102F, $1034)
        app_state.raw_data[0x10..0x14].copy_from_slice(&[0x2F, 0x34, 0x10, 0x10]);
        app_state.block_types[0x10..0x14].fill(BlockType::LoHiAddress);
        // $1020..=$1023: 4-byte struct (`player` at $1020)
        app_state.block_types[0x20..0x24].fill(BlockType::DataByte);
        app_state.insert_user_labels(&[(0x1020, "player")]);
        app_state.perform_analysis();

        // Populate both the LoHiAddress range (Tier 1) and the struct range (Tier 2)
        handle_call(
            "r2000_set_symbolic_offset",
            &json!({ "start_address": 0x1010, "end_address": 0x1013, "offset": -1 }),
            &mut app_state,
        )
        .expect("MCP call should return outer result")
        .expect("MCP tool call should succeed");
        handle_call(
            "r2000_set_symbolic_offset",
            &json!({
                "start_address": 0x1020,
                "end_address": 0x1023,
                "base": "player",
                "scope": "address"
            }),
            &mut app_state,
        )
        .expect("MCP call should return outer result")
        .expect("MCP tool call should succeed");

        assert!(
            app_state
                .annotations
                .get(Location::Offset(0x10))
                .and_then(|e| e.operand_offset)
                .is_some()
        );
        assert!(
            app_state
                .annotations
                .get(Location::Offset(0x22))
                .and_then(|e| e.address_offset)
                .is_some()
        );

        // Unbalanced parentheses (`"(0"`, `"0)"`, `"(0) + (0)"`) MUST fail with -32602 rather than
        // masquerading as clear tokens or silently skipping addresses!
        for bad_expr in ["(0", "0)", "(0) + (0)"] {
            let err = handle_call(
                "r2000_set_symbolic_offset",
                &json!({
                    "start_address": 0x1020,
                    "end_address": 0x1023,
                    "expression": bad_expr,
                    "scope": "address"
                }),
                &mut app_state,
            )
            .expect("MCP call should return outer result")
            .expect_err(&format!("unbalanced '{bad_expr}' must return error"));
            assert_eq!(err.code, -32602);
        }
        assert!(
            app_state
                .annotations
                .get(Location::Offset(0x22))
                .and_then(|e| e.address_offset)
                .is_some(),
            "Rejected unbalanced expression must leave existing offsets intact"
        );

        // Nested balanced parentheses `"( (0) )"` MUST clear every entry in multi-address ranges!
        handle_call(
            "r2000_set_symbolic_offset",
            &json!({
                "start_address": 0x1020,
                "end_address": 0x1023,
                "expression": "( (0) )",
                "scope": "address"
            }),
            &mut app_state,
        )
        .expect("MCP call should return outer result")
        .expect("nested balanced '( (0) )' must clear multi-address Tier 2 range");

        for addr in 0x1020u16..=0x1023u16 {
            assert!(
                app_state
                    .annotations
                    .get(Location::Offset(usize::from(addr - 0x1000)))
                    .and_then(|e| e.address_offset)
                    .is_none(),
                "Expected $102x address ${addr:04X} to be cleared by '( (0) )'"
            );
        }

        handle_call(
            "r2000_set_symbolic_offset",
            &json!({
                "start_address": 0x1010,
                "end_address": 0x1013,
                "expression": "( (0) )"
            }),
            &mut app_state,
        )
        .expect("MCP call should return outer result")
        .expect("nested balanced '( (0) )' must clear multi-entry Tier 1 range");

        for addr in 0x1010u16..=0x1013u16 {
            assert!(
                app_state
                    .annotations
                    .get(Location::Offset(usize::from(addr - 0x1000)))
                    .and_then(|e| e.operand_offset)
                    .is_none(),
                "Expected Tier 1 site ${addr:04X} to be cleared by '( (0) )'"
            );
        }
    }

    #[test]
    fn test_performance_64k_mcp_set_symbolic_offset_large_split_table_and_struct_ranges() {
        let mut app_state = AppState::build_64k_symbolic_offset_fixture();
        app_state.settings.auto_analyze = false;
        for pair_idx in 0..256u16 {
            let base_addr = 0x8000u16 + pair_idx * 16;
            app_state
                .annotations
                .update(Location::Offset(0x4100 + usize::from(pair_idx)), |e| {
                    e.operand_offset = Some(SymbolicOffset {
                        base: SymbolicOffsetBase::Location(Location::Offset(usize::from(
                            base_addr,
                        ))),
                        offset: -1,
                        radix: OffsetRadix::Decimal,
                    });
                });
        }

        // 1. 256-pair split table Tier 1 range update (also clearing all 256 second-half entries in O(N))
        handle_call(
            "r2000_set_symbolic_offset",
            &json!({
                "start_address": 0x4000,
                "end_address": 0x41FF,
                "offset": -1
            }),
            &mut app_state,
        )
        .expect("MCP call should return outer result")
        .expect("MCP tool call should succeed");

        // 2. 512-byte Tier 2 struct range update resolving `"big_struct"` via `SymbolicBaseCache`
        handle_call(
            "r2000_set_symbolic_offset",
            &json!({
                "start_address": 0x6000,
                "end_address": 0x61FF,
                "base": "big_struct",
                "scope": "address"
            }),
            &mut app_state,
        )
        .expect("MCP call should return outer result")
        .expect("MCP tool call should succeed");

        assert_eq!(
            app_state
                .annotations
                .get(Location::Offset(0x40FF))
                .and_then(|e| e.operand_offset)
                .map(|s| s.offset),
            Some(-1)
        );
        assert!(
            app_state
                .annotations
                .get(Location::Offset(0x41FF))
                .and_then(|e| e.operand_offset)
                .is_none()
        );
        assert_eq!(
            app_state
                .annotations
                .get(Location::Offset(0x61FF))
                .and_then(|e| e.address_offset)
                .map(|s| (s.base, s.offset)),
            Some((SymbolicOffsetBase::Location(Location::Offset(0x6000)), 511))
        );
    }

    #[test]
    fn test_r2000_set_symbolic_offset_scope_address_on_instruction_and_multi_site_clear() {
        let mut app_state = make_app_state(0x1000, 16);
        // $1000: STA $FC (85 FC), $1002: LDA $FD (A5 FD), $1004: LDA $00FF,X (BD FF 00), $1007: RTS (60)
        app_state.raw_data[0..8].copy_from_slice(&[0x85, 0xFC, 0xA5, 0xFD, 0xBD, 0xFF, 0x00, 0x60]);
        app_state.block_types[0..8].fill(BlockType::Code);
        app_state.insert_typed_user_labels(&[
            (0x1000, "main", LabelType::Subroutine),
            (0x00FB, "zp_ptr", LabelType::ZeroPagePointer),
        ]);
        app_state.perform_analysis();

        // Seed shadowing Tier 1 `operand_offset`s at `$1000` and `$1002`.
        app_state.apply_operand_offsets(&[
            (
                Addr(0x1000),
                Some(SymbolicOffset {
                    base: SymbolicOffsetBase::Location(Location::external_base(Addr(0x00FA))),
                    offset: 2,
                    radix: OffsetRadix::Decimal,
                }),
            ),
            (
                Addr(0x1002),
                Some(SymbolicOffset {
                    base: SymbolicOffsetBase::Location(Location::external_base(Addr(0x00FA))),
                    offset: 3,
                    radix: OffsetRadix::Decimal,
                }),
            ),
        ]);

        // Finding 8: `scope: "address"` on instruction `$1000` (`4096`) binds `$00FC` (`zp_ptr + 1`),
        // preserves `main` at `$1000`, and clears the shadowing Tier 1 offset at `$1000`.
        handle_call(
            "r2000_set_symbolic_offset",
            &json!({ "address": 4096, "offset": 1, "scope": "address" }),
            &mut app_state,
        )
        .expect("MCP call should return outer result")
        .expect("scope: address on instruction should bind target $00FC");

        assert_eq!(
            app_state
                .labels
                .get(&Location::Offset(0))
                .expect("label at $1000 should exist")[0]
                .name,
            "main"
        );
        assert!(
            app_state
                .annotations
                .get(Location::Offset(0))
                .and_then(|e| e.address_offset)
                .is_none()
        );
        assert!(
            app_state
                .annotations
                .get(Location::Offset(0))
                .and_then(|e| e.operand_offset)
                .is_none()
        );
        assert_eq!(
            app_state
                .annotations
                .get(Location::external_base(Addr(0x00FC)))
                .and_then(|e| e.address_offset)
                .map(|s| (s.base, s.offset)),
            Some((
                SymbolicOffsetBase::Location(Location::external_base(Addr(0x00FB))),
                1
            ))
        );

        // Finding 6: multi-site `scope: "address"` across `$1000..=$1003` clears Tier 1 on `$1002` too.
        handle_call(
            "r2000_set_symbolic_offset",
            &json!({
                "start_address": 0x1000,
                "end_address": 0x1003,
                "base": "zp_ptr",
                "scope": "address"
            }),
            &mut app_state,
        )
        .expect("MCP call should return outer result")
        .expect("multi-site scope: address range should succeed");
        assert!(
            app_state
                .annotations
                .get(Location::Offset(2))
                .and_then(|e| e.operand_offset)
                .is_none()
        );
        assert_eq!(
            app_state
                .annotations
                .get(Location::external_base(Addr(0x00FD)))
                .and_then(|e| e.address_offset)
                .map(|s| (s.base, s.offset)),
            Some((
                SymbolicOffsetBase::Location(Location::external_base(Addr(0x00FB))),
                2
            ))
        );

        // Finding 2: Tier 2 `scope: "address"` rejects `base > $00FF` on `$00FF` both directly and via `$1004`.
        let err_ext = handle_call(
            "r2000_set_symbolic_offset",
            &json!({ "address": 0x00FF, "expression": "$0100 - 1", "scope": "address" }),
            &mut app_state,
        )
        .expect("MCP call should return outer result")
        .expect_err("Tier 2 on $00FF must reject base > $00FF");
        assert_eq!(err_ext.code, -32602);

        let err_via_inst = handle_call(
            "r2000_set_symbolic_offset",
            &json!({ "address": 0x1004, "expression": "$0100 - 1", "scope": "address" }),
            &mut app_state,
        )
        .expect("MCP call should return outer result")
        .expect_err("Tier 2 via 3-byte $1004 targeting $00FF must reject base > $00FF");
        assert_eq!(err_via_inst.code, -32602);
    }

    #[test]
    fn test_r2000_set_symbolic_offset_zero_offset_rejection_and_multi_entry_word_skip() {
        let mut app_state = make_app_state(0x1000, 0x30);
        // $1010..=$1015: 3-entry `.word` table (`[table, table + 2, table + 4]` where `table = $1020`)
        app_state.raw_data[0x10..0x16].copy_from_slice(&[0x20, 0x10, 0x22, 0x10, 0x24, 0x10]);
        app_state.block_types[0x10..0x16].fill(BlockType::Address);
        app_state.insert_typed_user_labels(&[
            (0x00FB, "zp_ptr", LabelType::ZeroPagePointer),
            (0x1020, "table", LabelType::Field),
        ]);
        app_state.perform_analysis();

        // Seed an offset on `$00FC` (`252`) to verify clear behavior.
        handle_call(
            "r2000_set_symbolic_offset",
            &json!({ "address": 252, "base": "zp_ptr" }),
            &mut app_state,
        )
        .expect("MCP call should return outer result")
        .expect("MCP tool call should succeed");

        // 1. `{"address": 251, "base": "zp_ptr"}` (`base == target`) fails with `-32602`.
        let err_same = handle_call(
            "r2000_set_symbolic_offset",
            &json!({ "address": 251, "base": "zp_ptr" }),
            &mut app_state,
        )
        .expect("MCP call should return outer result")
        .expect_err("base == target must fail with -32602");
        assert_eq!(err_same.code, -32602);

        // 2. `{"address": 252, "base": "zp_ptr", "offset": 0}` fails upfront with `-32602`.
        let err_combo = handle_call(
            "r2000_set_symbolic_offset",
            &json!({ "address": 252, "base": "zp_ptr", "offset": 0 }),
            &mut app_state,
        )
        .expect("MCP call should return outer result")
        .expect_err("combining base with offset 0 must fail with -32602");
        assert_eq!(err_combo.code, -32602);
        assert!(
            app_state
                .annotations
                .get(Location::external_base(Addr(0x00FC)))
                .and_then(|e| e.address_offset)
                .is_some()
        );

        // 3. `{"address": 252, "offset": 0}` clears cleanly.
        handle_call(
            "r2000_set_symbolic_offset",
            &json!({ "address": 252, "offset": 0 }),
            &mut app_state,
        )
        .expect("MCP call should return outer result")
        .expect("offset: 0 alone must clear cleanly");
        assert!(
            app_state
                .annotations
                .get(Location::external_base(Addr(0x00FC)))
                .and_then(|e| e.address_offset)
                .is_none()
        );

        // 4. Multi-entry `.word` range `[table, table + 2, table + 4]` skips entry 0 (`table`)
        //    and sets `+ 2` and `+ 4` on entries 1 (`$1012`) and 2 (`$1014`).
        let prior_entry0 = SymbolicOffset {
            base: SymbolicOffsetBase::Location(Location::Offset(0x1F)),
            offset: 1,
            radix: OffsetRadix::Decimal,
        };
        app_state.apply_operand_offsets(&[(Addr(0x1010), Some(prior_entry0))]);

        handle_call(
            "r2000_set_symbolic_offset",
            &json!({
                "start_address": 0x1010,
                "end_address": 0x1015,
                "base": "table"
            }),
            &mut app_state,
        )
        .expect("MCP call should return outer result")
        .expect("multi-entry .word range with base: table should succeed");

        assert_eq!(
            app_state
                .annotations
                .get(Location::Offset(0x10))
                .and_then(|e| e.operand_offset),
            Some(prior_entry0)
        );
        assert_eq!(
            app_state
                .annotations
                .get(Location::Offset(0x12))
                .and_then(|e| e.operand_offset)
                .map(|s| (s.base, s.offset)),
            Some((SymbolicOffsetBase::Location(Location::Offset(0x20)), 2))
        );
        assert_eq!(
            app_state
                .annotations
                .get(Location::Offset(0x14))
                .and_then(|e| e.operand_offset)
                .map(|s| (s.base, s.offset)),
            Some((SymbolicOffsetBase::Location(Location::Offset(0x20)), 4))
        );
    }

    #[test]
    fn test_r2000_set_symbolic_offset_word_table_hint_and_rts_schema_guidance() {
        let schemas = tool_schemas();
        let sym_schema = schemas
            .iter()
            .find(|s| s["name"] == "r2000_set_symbolic_offset")
            .expect("r2000_set_symbolic_offset schema");
        let sym_desc = sym_schema["description"]
            .as_str()
            .expect("description should be string");
        assert!(sym_desc.contains("lo_hi_address"));
        assert!(sym_desc.contains("lo_hi_word"));

        let dt_schema = schemas
            .iter()
            .find(|s| s["name"] == "r2000_set_data_type")
            .expect("r2000_set_data_type schema");
        let dt_desc = dt_schema["description"]
            .as_str()
            .expect("description should be string");
        assert!(dt_desc.contains("lo_hi_address"));
        assert!(dt_desc.contains("r2000_set_symbolic_offset"));

        let mut app_state = make_app_state(0x0800, 0x60);
        // $082F..=$0834: 3-entry split RTS table ($0834, $083E, $0848) mistakenly set to LoHiWord
        app_state.raw_data[0x2F..0x35].copy_from_slice(&[0x34, 0x3E, 0x48, 0x08, 0x08, 0x08]);
        app_state.block_types[0x2F..0x35].fill(BlockType::LoHiWord);
        app_state.insert_typed_user_labels(&[
            (0x0835, "state_0", LabelType::Subroutine),
            (0x083F, "state_1", LabelType::Subroutine),
            (0x0849, "state_2", LabelType::Subroutine),
        ]);
        app_state.perform_analysis();

        let err = handle_call(
            "r2000_set_symbolic_offset",
            &json!({
                "start_address": 0x082F,
                "end_address": 0x0834,
                "offset": -1,
                "scope": "operand"
            }),
            &mut app_state,
        )
        .expect("MCP call should return outer result")
        .expect_err("LoHiWord must reject operand-scope offset with actionable hint");
        assert_eq!(err.code, -32602);
        assert!(err.message.contains("lo_hi_address"));

        // Converting to `lo_hi_address` + `offset: -1, scope: "operand"` formats `<(state_0 - 1)` cleanly.
        handle_call(
            "r2000_set_data_type",
            &json!({
                "start_address": 0x082F,
                "end_address": 0x0834,
                "data_type": "lo_hi_address"
            }),
            &mut app_state,
        )
        .expect("MCP call should return outer result")
        .expect("convert to lo_hi_address");

        handle_call(
            "r2000_set_symbolic_offset",
            &json!({
                "start_address": 0x082F,
                "end_address": 0x0834,
                "offset": -1,
                "scope": "operand"
            }),
            &mut app_state,
        )
        .expect("MCP call should return outer result")
        .expect("lo_hi_address RTS offset -1 should succeed");

        let lo_line = app_state
            .disassembly
            .iter()
            .find(|l| l.address == Addr(0x082F) && !l.bytes.is_empty())
            .expect("lo row at $082F");
        assert_eq!(
            lo_line.operand,
            "<(state_0 - 1), <(state_1 - 1), <(state_2 - 1)"
        );
    }

    #[test]
    fn test_mcp_region_boundaries_external_and_non_addressable_guards() {
        let mut app_state = make_app_state(0x0800, 24);
        app_state
            .create_add_region_command(AddressRegion {
                id: RegionId(1),
                file_start: 8,
                file_end: 16,
                kind: RegionKind::Relocated {
                    runtime_origin: Addr(0x0334),
                },
                name: Some("r1".to_string()),
                pre_label: None,
                disallow_inward: false,
                disallow_outward: false,
            })
            .expect("add R1")
            .apply(&mut app_state);
        app_state
            .create_add_region_command(AddressRegion {
                id: RegionId(2),
                file_start: 16,
                file_end: 24,
                kind: RegionKind::NonAddressable,
                name: Some("r2".to_string()),
                pre_label: None,
                disallow_inward: false,
                disallow_outward: false,
            })
            .expect("add R2")
            .apply(&mut app_state);
        app_state.disassemble();

        // 1. Bare range crossing Base ($0800) into Relocated ($0337) is rejected.
        let cross_err = resolve_mcp_offset_range(
            &app_state,
            &json!({ "start_address": 0x0800, "end_address": 0x0337 }),
        )
        .expect_err("cross-region bare range must fail");
        assert_eq!(cross_err.code, -32602);

        // 2. Symbolic target span mixing internal R1 ($0334..=$0340) fails.
        let mix_err = resolve_symbolic_target_span(
            &app_state,
            &json!({ "start_address": 0x0332, "end_address": 0x0340 }),
        )
        .expect_err("mixed internal/external range must fail");
        assert_eq!(mix_err.code, -32602);

        // 3. toggle_splitter, set_immediate_format, apply_enum_usage reject external & NonAddressable.
        for bad_args in [json!({ "address": 0xD020 }), json!({ "offset": 16 })] {
            assert_eq!(
                toggle_splitter_impl(&mut app_state, &bad_args)
                    .expect_err("toggle_splitter must reject")
                    .code,
                -32602,
                "toggle_splitter should return -32602 for {bad_args:?}"
            );
            assert_eq!(
                set_immediate_format_mcp_impl(
                    &mut app_state,
                    &json!({
                        "address": bad_args.get("address").cloned().unwrap_or(Value::Null),
                        "file_offset": bad_args.get("offset").cloned().unwrap_or(Value::Null),
                        "format": "hex"
                    })
                )
                .expect_err("set_immediate_format must reject")
                .code,
                -32602,
                "set_immediate_format should return -32602 for {bad_args:?}"
            );
            assert_eq!(
                apply_enum_usage_impl(&mut app_state, &bad_args)
                    .expect_err("apply_enum_usage must reject")
                    .code,
                -32602,
                "apply_enum_usage should return -32602 for {bad_args:?}"
            );
        }

        // 4. parse_target_space_arg rejects NonAddressable R2.
        let pin_err =
            set_target_region_impl(&mut app_state, &json!({ "offset": 0, "target_region": 2 }))
                .expect_err("pinning target_region to NonAddressable R2 must fail");
        assert_eq!(pin_err.code, -32602);
    }

    #[test]
    fn test_set_symbolic_offset_honors_pin_on_split_table_second_pair_location() {
        let mut app_state = AppState::new();
        // Split Lo/Hi table at offset 0 (lo=$35, hi=$03 -> $0335). R1 and R2 both start at $0334.
        let mut raw = vec![0x35, 0x03];
        raw.extend_from_slice(&[0xEA; 16]);
        app_state
            .load_binary(Addr(0x0800), raw)
            .expect("load fixture");
        app_state.block_types = vec![BlockType::LoHiAddress; 2];
        app_state.block_types.extend(vec![BlockType::Code; 16]);
        for (id, s, e) in [(1, 2, 10), (2, 10, 18)] {
            app_state
                .create_add_region_command(AddressRegion {
                    id: RegionId(id),
                    file_start: s,
                    file_end: e,
                    kind: RegionKind::Relocated {
                        runtime_origin: Addr(0x0334),
                    },
                    name: None,
                    pre_label: None,
                    disallow_inward: false,
                    disallow_outward: false,
                })
                .expect("add overlay")
                .apply(&mut app_state);
        }
        // Pin target_region ONLY on second_pair_location (hi byte at offset 1).
        app_state.annotations.update(Location::Offset(1), |e| {
            e.target_region = Some(TargetSpace::Region(RegionId(1)));
        });
        app_state
            .create_set_user_label_command_at(
                Location::Offset(2),
                "r1_entry",
                LabelLocality::Global,
            )
            .expect("label r1_entry")
            .apply(&mut app_state);

        // Global-scope set_symbolic_offset on offset 0 targeting `$0335` (`r1_entry + 1`)
        // must honor the pin on second_pair_location (offset 1) instead of failing ambiguous.
        let res = set_symbolic_offset_impl(
            &mut app_state,
            &json!({
                "file_offset": 0,
                "offset": 1,
                "scope": "address"
            }),
        );
        assert!(
            res.is_ok(),
            "split table pin on second_pair_location must disambiguate: {res:?}"
        );
        assert!(
            app_state
                .annotations
                .get(Location::Offset(3))
                .and_then(|e| e.address_offset)
                .is_some(),
            "address_offset must be written to R1:$0335 (Offset(3))"
        );
    }

    #[test]
    fn mcp_enum_rejects_invalid_variant_keys_and_non_addressable_region_clears_isolation() {
        let mut app_state = AppState::new();
        app_state
            .load_binary(Addr(0x0800), vec![0xEA; 16])
            .expect("load fixture");

        let create_err =
            create_project_enum_impl(&mut app_state, "COLORS", None, &json!({ "RED": "0" }))
                .expect_err("non-numeric enum variant key must be rejected");
        assert_eq!(create_err.code, -32602);
        assert!(!app_state.enums.contains_key("COLORS"));

        create_project_enum_impl(&mut app_state, "COLORS", None, &json!({ "0": "BLACK" }))
            .expect("valid enum creation should succeed");
        let update_err = update_project_enum_impl(
            &mut app_state,
            "COLORS",
            None,
            None,
            Some(&json!({ "0xGG": "BAD" })),
        )
        .expect_err("invalid enum variant key on update must be rejected");
        assert_eq!(update_err.code, -32602);

        // Creating a NonAddressable region with disallow flags must clear them.
        set_region_impl(
            &mut app_state,
            &json!({
                "start_offset": 0,
                "end_offset": 8,
                "kind": "non_addressable",
                "disallow_inward": true,
                "disallow_outward": true
            }),
        )
        .expect("create NonAddressable region");
        let region = app_state
            .address_map
            .regions()
            .first()
            .expect("region persisted");
        assert!(!region.disallow_inward);
        assert!(!region.disallow_outward);
    }

    #[test]
    fn mcp_update_and_remove_scope_support_resize_relabel_no_change_and_undo() {
        let mut app_state = AppState::new();
        app_state
            .load_binary(Addr(0x0800), vec![0xEA; 32])
            .expect("load fixture");

        // Create initial scope $0800..=$080F.
        let add_cmd = app_state
            .create_add_scope_command(0, 15)
            .expect("add initial scope");
        app_state.apply_command_with_analysis(add_cmd.command);
        assert_eq!(app_state.annotations.scopes().get(&0), Some(&15));

        // No-op update succeeds cleanly without pushing an empty command.
        let ptr_before = app_state.undo_stack.pointer();
        let noop_res =
            update_scope_impl(&mut app_state, &json!({ "address": 0x0804 })).expect("noop update");
        assert!(
            noop_res["content"][0]["text"]
                .as_str()
                .expect("text")
                .contains("No changes made")
        );
        assert_eq!(app_state.undo_stack.pointer(), ptr_before);

        // Resize end to $0817 and rename start label to `my_routine`.
        let upd_res = update_scope_impl(
            &mut app_state,
            &json!({
                "address": 0x0804,
                "end_address": "$0817",
                "label": "my_routine"
            }),
        )
        .expect("resize and relabel scope");
        assert!(
            upd_res["content"][0]["text"]
                .as_str()
                .expect("text")
                .contains("Updated scope")
        );
        assert_eq!(app_state.annotations.scopes().get(&0), Some(&23));
        assert!(
            app_state
                .labels
                .get(&Location::Offset(0))
                .is_some_and(|ls| ls.iter().any(|l| l.name == "my_routine"))
        );

        // Conflicting start_offset + start_address is rejected with -32602.
        assert_eq!(
            update_scope_impl(
                &mut app_state,
                &json!({
                    "address": 0x0804,
                    "start_offset": 0,
                    "start_address": 0x0800
                })
            )
            .expect_err("conflicting start args must fail")
            .code,
            -32602
        );

        // Remove scope by an interior address; preserves the `my_routine` label.
        let rm_res =
            remove_scope_impl(&mut app_state, &json!({ "address": 0x0810 })).expect("remove scope");
        assert!(
            rm_res["content"][0]["text"]
                .as_str()
                .expect("text")
                .contains("Removed scope")
        );
        assert!(app_state.annotations.scopes().is_empty());
        assert!(
            app_state
                .labels
                .get(&Location::Offset(0))
                .is_some_and(|ls| ls.iter().any(|l| l.name == "my_routine")),
            "removing scope must preserve the existing start label"
        );

        // Removing where no scope exists returns -32602.
        assert_eq!(
            remove_scope_impl(&mut app_state, &json!({ "address": 0x0810 }))
                .expect_err("missing scope removal must fail")
                .code,
            -32602
        );

        // Undo restores the removed scope.
        app_state.undo_last_command();
        assert_eq!(app_state.annotations.scopes().get(&0), Some(&23));
    }

    #[test]
    fn test_r2000_update_scope_variables_and_decode_basic() {
        // 1. Scoped ZP variables via r2000_update_scope (set, clear, undo, and error handling).
        let mut app_state = common::make_app_state(0x1000, 4);
        app_state.raw_data = vec![0xA5, 0xFB, 0x60, 0xEA];
        app_state.block_types = vec![BlockType::Code; 4];
        app_state
            .create_add_scope_command(0, 2)
            .expect("add scope")
            .command
            .apply(&mut app_state);
        app_state.disassemble();

        update_scope_impl(
            &mut app_state,
            &json!({
                "address": 0x1000,
                "variables": { "$FB": "src_ptr" }
            }),
        )
        .expect("set scope variables");
        assert_eq!(
            app_state.annotations.scope_var_for_offset(0, Addr(0x00FB)),
            Some("src_ptr")
        );

        // Non-ZP address rejected with -32602.
        assert_eq!(
            update_scope_impl(
                &mut app_state,
                &json!({
                    "address": 0x1000,
                    "variables": { "$0100": "bad_var" }
                })
            )
            .expect_err("non-ZP address must fail")
            .code,
            -32602
        );

        // Removing scope and undoing restores scope variables cleanly.
        remove_scope_impl(&mut app_state, &json!({ "address": 0x1000 })).expect("remove scope");
        assert_eq!(
            app_state.annotations.scope_var_for_offset(0, Addr(0x00FB)),
            None
        );
        app_state.undo_last_command();
        assert_eq!(
            app_state.annotations.scope_var_for_offset(0, Addr(0x00FB)),
            Some("src_ptr")
        );

        // 2. Native BASIC decoder via r2000_decode_basic.
        // $0801..$080C (11 bytes): 10 SYS 2062 ($080E), next=$080C
        // $080C..$080E (2 bytes): $00 $00 terminator
        // $080E..$0811 (3 bytes): LDA #$00 / RTS
        let raw = vec![
            0x0C, 0x08, 0x0A, 0x00, 0x9E, b' ', b'2', b'0', b'6', b'2', 0x00, 0x00, 0x00, 0xA9,
            0x00, 0x60,
        ];
        let mut basic_state = common::make_app_state(0x0801, raw.len());
        basic_state.raw_data = raw;
        basic_state.block_types = vec![BlockType::Undefined; 16];
        basic_state.disassemble();

        let res = decode_basic_impl(&mut basic_state, &json!({})).expect("decode BASIC");
        let parsed: Value = serde_json::from_str(
            res["content"][0]["text"]
                .as_str()
                .expect("JSON response text"),
        )
        .expect("parse response JSON");
        assert_eq!(parsed["line_count"], 1);
        assert_eq!(parsed["lines"][0]["text"], "10 SYS 2062");
        assert_eq!(parsed["disassembled_sys"], 2062);
        assert_eq!(basic_state.block_types[0..2], [BlockType::Address; 2]);
        assert_eq!(basic_state.block_types[2..4], [BlockType::DataWord; 2]);
        assert_eq!(basic_state.block_types[4..11], [BlockType::DataByte; 7]);
        assert_eq!(basic_state.block_types[11..13], [BlockType::DataWord; 2]);
        assert_eq!(basic_state.block_types[13..16], [BlockType::Code; 3]);
        assert_eq!(
            basic_state
                .annotations
                .get(Location::Offset(0))
                .and_then(|e| e.user_side_comment.as_deref()),
            Some("10 SYS 2062")
        );

        // Undo reverts the entire BASIC decode + SYS disassembly atomically.
        basic_state.undo_last_command();
        assert!(
            basic_state
                .block_types
                .iter()
                .all(|&b| b == BlockType::Undefined)
        );
    }
}
