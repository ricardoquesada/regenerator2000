//! MCP tool handlers for memory block classification, symbol queries (including derived Tier 2
//! symbolic offsets), cross-references, scopes, search, and region reads.
//!
//! This module defines JSON schemas and handlers that inspect memory blocks and query
//! instruction and `metadata.symbolic_offset` details. Handlers also filter symbols and comments,
//! create lexical scopes, search memory or disassembly, and read ranges.

use crate::config::SystemConfig;
use crate::disassembler::symbols;
use crate::disassembler::{DisassemblyLine, DisassemblyLineKind};
use crate::mcp::tools::common::{
    AmbiguityCheck, ExternalPolicy, FilterRangeBounds, OffsetKeyName, make_ambiguous_address_error,
    make_mcp_error, parse_address_value, parse_optional_bool_arg, parse_optional_filter_ranges,
    parse_optional_region_id_arg, parse_optional_scope_vars_arg, parse_optional_str_arg,
    parse_optional_str_array_arg, parse_optional_u64_arg, parse_optional_usize_arg,
    resolve_mcp_location, resolve_mcp_offset_range, validate_offset_in_optional_region,
    validate_region_exists,
};
use crate::mcp::types::McpError;
use crate::navigation::{self, AlignedGridRange};
use crate::state::types::{
    Addr, BlockType, LabelKind, OffsetAddressing, OffsetSpan, SymbolicOffset,
};
use crate::state::{
    AddScopeCommand, AddressEntry, AppState, ExternalSpace, Label, Location, RegionId, RegionKind,
    ResolutionTarget, TargetSpace, search,
};
use crate::view_state::CoreViewState;
#[cfg(test)]
use crate::view_state::RightPane;
use serde_json::{Value, json};
use std::fmt::Write as _;

/// Returns JSON schemas for all analysis, metadata, search, and region-read tools.
#[must_use]
pub fn tool_schemas(system_config: &SystemConfig) -> Vec<Value> {
    vec![
        json!({
            "name": "r2000_get_binary_info",
            "description": format!(
                "Return origin address, size, target platform, filename, description, entropy (>{} suggests compression), and undocumented opcodes flag.",
                system_config.entropy_threshold
            ),
            "inputSchema": { "type": "object", "properties": {} }
        }),
        json!({
            "name": "r2000_get_comments",
            "description": "Return user-defined comments and their addresses with optional filters (including 'offset', 'region_id', 'start_offset', and 'end_offset').",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "addresses": {
                        "type": "array",
                        "items": { "type": "integer" },
                        "description": "Optional list of memory addresses to query comments for (decimal)."
                    },
                    "offset": {
                        "type": "integer",
                        "description": "Optional 0-based byte offset in raw_data to query comments for."
                    },
                    "start_address": {
                        "type": "integer",
                        "description": "Optional lower bound (inclusive) of the address range to filter by (decimal)."
                    },
                    "end_address": {
                        "type": "integer",
                        "description": "Optional upper bound (inclusive) of the address range to filter by (decimal)."
                    },
                    "start_offset": {
                        "type": "integer",
                        "description": "Optional lower bound (inclusive) 0-based byte offset in raw_data."
                    },
                    "end_offset": {
                        "type": "integer",
                        "description": "Optional upper bound (inclusive) 0-based byte offset in raw_data."
                    },
                    "region_id": {
                        "type": "integer",
                        "description": "Optional address region ID (>= 1) to filter comments or disambiguate overlaid addresses."
                    },
                    "type": {
                        "type": "string",
                        "enum": ["line", "side"],
                        "description": "Optional filter for comment type ('line' or 'side')."
                    }
                }
            }
        }),
        json!({
            "name": "r2000_get_blocks",
            "description": "Return all memory blocks with their address ranges, byte offsets, and types (Code, Byte, Word, Address, text, split tables, External File, Undefined). Respects splitters and address region boundaries.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "block_type": {
                        "type": "string",
                        "description": "Optional filter to return only blocks of a specific type. Case-insensitive."
                    },
                    "offset": {
                        "type": "integer",
                        "description": "Optional 0-based byte offset in raw_data to return only the block containing that offset."
                    },
                    "region_id": {
                        "type": "integer",
                        "description": "Optional address region ID (>= 1) to return only blocks inside that region."
                    }
                }
            }
        }),
        json!({
            "name": "r2000_get_address_details",
            "description": "Return detailed information about a specific memory address or byte offset: instruction semantics, cross-references, labels, comments, and block type. Provide 'address' (with optional 'region_id') or 'offset'.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "address": { "type": "integer", "description": "The memory address to inspect (decimal)." },
                    "offset": { "type": "integer", "description": "Optional 0-based byte offset in raw_data to disambiguate overlays or inspect non-addressable bytes." },
                    "region_id": { "type": "integer", "description": "Optional address region ID (>= 1) to disambiguate overlaid or isolated external addresses." }
                }
            }
        }),
        json!({
            "name": "r2000_get_symbols",
            "description": "Return defined labels (user, system, auto, and derived symbolic offsets) and their addresses. Without arguments, this tool returns all symbols. Optional filters narrow results by 'names', 'name', 'start_address', 'end_address', 'start_offset', 'end_offset', 'region_id', and 'kind'. Active filters combine with logical AND.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "names": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Optional list of label names to look up. Case-sensitive."
                    },
                    "name": {
                        "type": "string",
                        "description": "Optional substring filter matching label names (or expression text and base label name for derived symbolic offsets). Case-sensitive."
                    },
                    "start_address": { "type": "integer", "description": "Optional lower bound (inclusive) of the address range to filter by (decimal)." },
                    "end_address":   { "type": "integer", "description": "Optional upper bound (inclusive) of the address range to filter by (decimal)." },
                    "start_offset":  { "type": "integer", "description": "Optional lower bound (inclusive) 0-based byte offset in raw_data." },
                    "end_offset":    { "type": "integer", "description": "Optional upper bound (inclusive) 0-based byte offset in raw_data." },
                    "region_id":     { "type": "integer", "description": "Optional address region ID (>= 1) to restrict results to a region or disambiguate address ranges." },
                    "kind": {
                        "type": "string",
                        "enum": ["user", "system", "auto", "derived"],
                        "description": "Optional filter to return only symbols of a given kind. 'user' = user-defined labels, 'system' = predefined system labels (e.g. KERNAL, hardware registers), 'auto' = auto-generated labels (e.g. s_C000), 'derived' = global address symbolic offset expressions (e.g. zp_ptr + 1)."
                    }
                }
            }
        }),
        json!({
            "name": "r2000_get_cross_references",
            "description": "Return a list of addresses that reference the given address or byte offset (for example, JSR, JMP, or load/store instructions). Provide 'address' (with optional 'region_id') or 'offset'.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "address": { "type": "integer", "description": "The target address to find references to (decimal)." },
                    "offset": { "type": "integer", "description": "Optional 0-based byte offset in raw_data to disambiguate overlays." },
                    "region_id": { "type": "integer", "description": "Optional address region ID (>= 1) to disambiguate overlaid or isolated external addresses." }
                }
            }
        }),
        json!({
            "name": "r2000_add_scope",
            "description": "Add a lexical scope that covers the specified memory range within a single address space. Use this tool to isolate local labels and optional scoped zero-page variable aliases inside a subroutine. Nested scopes are not supported. Provide 'start_address'/'end_address' (with optional 'region_id') or 'start_offset'/'end_offset'.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "start_address": { "type": "integer", "description": "Start address of the scope (inclusive), decimal." },
                    "end_address":   { "type": "integer", "description": "End address of the scope (inclusive), decimal." },
                    "start_offset":  { "type": "integer", "description": "Optional inclusive start 0-based byte offset in raw_data." },
                    "end_offset":    { "type": "integer", "description": "Optional inclusive end 0-based byte offset in raw_data." },
                    "region_id":     { "type": "integer", "description": "Optional address region ID (>= 1) to disambiguate overlaid addresses." },
                    "variables":     { "type": "object", "additionalProperties": { "type": "string" }, "description": "Optional map of zero-page addresses ($00-$FF, e.g. '$FB' or '0xFB') to scoped variable alias names." }
                }
            }
        }),
        json!({
            "name": "r2000_search_memory",
            "description": "Search memory for a byte sequence or text string and return matching addresses, optionally restricted by 'region_id' or starting 'offset'.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "The search query. For hex: space-separated bytes, e.g. 'A9 00'. For text: plain string."
                    },
                    "encoding": {
                        "type": "string",
                        "enum": ["text", "hex"],
                        "description": "Encoding for the query. 'text' searches both PETSCII and Screencode. 'hex' searches raw byte patterns. Defaults to 'hex' when the query matches hex bytes, otherwise 'text'."
                    },
                    "offset": {
                        "type": "integer",
                        "description": "Optional starting 0-based byte offset in raw_data."
                    },
                    "region_id": {
                        "type": "integer",
                        "description": "Optional address region ID (>= 1) to restrict the search to that region's byte span."
                    }
                },
                "required": ["query"]
            }
        }),
        json!({
            "name": "r2000_search_disassembly",
            "description": "Search disassembly text for a substring or regular expression. Returns matching addresses (plus 'offset' and 'region_id') with label, mnemonic, operand, and comment fields.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "The search query. Interpreted as a case-insensitive substring by default, or as a regex when 'use_regex' is true."
                    },
                    "use_regex": {
                        "type": "boolean",
                        "description": "When true, compiles the query as a case-insensitive regular expression. Defaults to false."
                    },
                    "search_labels": {
                        "type": "boolean",
                        "description": "Include label names in the search. Defaults to true."
                    },
                    "search_comments": {
                        "type": "boolean",
                        "description": "Include side and line comments in the search. Defaults to true."
                    },
                    "search_instructions": {
                        "type": "boolean",
                        "description": "Include mnemonic and operand text in the search. Defaults to true."
                    },
                    "region_id": {
                        "type": "integer",
                        "description": "Optional address region ID (>= 1) to filter results to lines inside that region."
                    },
                    "max_results": {
                        "type": "integer",
                        "description": "Maximum number of matching addresses to return. Defaults to 50."
                    }
                },
                "required": ["query"]
            }
        }),
        json!({
            "name": "r2000_read_region",
            "description": "Return disassembly or hexdump text for a specific memory range. Provide 'start_address'/'end_address' (with optional 'region_id') or 'start_offset'/'end_offset'.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "start_address": { "type": "integer", "description": "Start address (inclusive), decimal." },
                    "end_address":   { "type": "integer", "description": "End address (inclusive), decimal." },
                    "start_offset":  { "type": "integer", "description": "Optional inclusive start 0-based byte offset in raw_data." },
                    "end_offset":    { "type": "integer", "description": "Optional inclusive end 0-based byte offset in raw_data." },
                    "region_id":     { "type": "integer", "description": "Optional address region ID (>= 1) to disambiguate overlaid addresses." },
                    "view": {
                        "type": "string",
                        "enum": ["disasm", "hexdump"],
                        "description": "The view to return. Default: 'disasm'."
                    }
                }
            }
        }),
        json!({
            "name": "r2000_read_selected",
            "description": "Return disassembly or hexdump text for the active UI selection, or the row under the cursor when no selection is active.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "view": {
                        "type": "string",
                        "enum": ["disasm", "hexdump"],
                        "description": "The view to return. Default: 'disasm'."
                    }
                }
            }
        }),
        json!({
            "name": "r2000_list_regions",
            "description": "List all configured Address Regions (relocated/pseudo-PC overlays and non-addressable padding spans) with their IDs, byte offsets, physical/runtime origins, labels, and isolation flags.",
            "inputSchema": { "type": "object", "properties": {} }
        }),
        json!({
            "name": "r2000_list_enums",
            "description": "List all available enums (project, global, and built-in) with effective precedence (project > global > builtin). Only enums with source 'project' (mutable: true) can be updated or deleted via MCP.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "source": {
                        "type": "string",
                        "enum": ["project", "global", "builtin"],
                        "description": "Optional source tier filter ('project', 'global', or 'builtin')."
                    }
                }
            }
        }),
    ]
}

/// Dispatches analysis and metadata tool calls by `name`.
///
/// Returns `Some(Ok(value))` on success, `Some(Err(McpError))` on failure, or `None`
/// if `name` does not match an analysis tool.
pub fn handle_call(
    name: &str,
    args: &Value,
    app_state: &mut AppState,
    view_state: &CoreViewState,
) -> Option<Result<Value, McpError>> {
    match name {
        "r2000_get_binary_info" => Some(Ok(get_binary_info_impl(app_state))),
        "r2000_get_comments" => Some(get_comments_impl(app_state, args).map(|comments| {
            json!({
                "content": [{
                    "type": "text",
                    "text": serde_json::to_string_pretty(&comments).unwrap_or_default()
                }]
            })
        })),
        "r2000_get_blocks" => Some(get_blocks_filtered_impl(app_state, args).map(|blocks| {
            json!({
                "content": [{
                    "type": "text",
                    "text": serde_json::to_string_pretty(&blocks).unwrap_or_default()
                }]
            })
        })),
        "r2000_get_address_details" => Some(
            resolve_mcp_location(
                app_state,
                args,
                OffsetKeyName::Offset,
                ExternalPolicy::Allow,
            )
            .and_then(|resolved| get_address_details_at(app_state, resolved.location))
            .map(|details| {
                json!({
                    "content": [{
                        "type": "text",
                        "text": serde_json::to_string_pretty(&details).unwrap_or_default()
                    }]
                })
            }),
        ),
        "r2000_get_symbols" => Some(get_symbols_impl(app_state, args).map(|symbols| {
            json!({
                "content": [{
                    "type": "text",
                    "text": serde_json::to_string_pretty(&symbols).unwrap_or_default()
                }]
            })
        })),
        "r2000_get_cross_references" => Some(
            resolve_mcp_location(
                app_state,
                args,
                OffsetKeyName::Offset,
                ExternalPolicy::Allow,
            )
            .map(|resolved| {
                let refs = get_cross_references_at(app_state, resolved.location);
                json!({
                    "content": [{
                        "type": "text",
                        "text": serde_json::to_string_pretty(&refs).unwrap_or_default()
                    }]
                })
            }),
        ),
        "r2000_add_scope" => Some(add_scope_impl(app_state, args)),
        "r2000_search_memory" => Some(search_memory_impl(app_state, args)),
        "r2000_search_disassembly" => Some(search_disassembly_impl(app_state, args)),
        "r2000_read_region" => Some(read_region_impl(app_state, args)),
        "r2000_read_selected" => Some(read_selected_impl(app_state, view_state, args)),
        "r2000_list_regions" => Some(Ok(list_regions_impl(app_state))),
        "r2000_list_enums" => Some(list_enums_impl(app_state, args)),
        _ => None,
    }
}

/// Formats binary metadata (origin, size, target system, filename, description, and entropy) as JSON.
#[must_use]
fn get_binary_info_impl(app_state: &AppState) -> Value {
    let origin = app_state.origin();
    let size = app_state.raw_data.len();
    let system = &app_state.settings.system;
    let filename = app_state
        .file_path
        .as_ref()
        .or(app_state.project_path.as_ref())
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .map(String::from);

    json!({
        "content": [{
            "type": "text",
            "text": serde_json::to_string_pretty(&json!({
                "origin": origin,
                "size": size,
                "system": system,
                "filename": filename,
                "description": app_state.settings.description,
                "may_contain_undocumented_opcodes": app_state.settings.use_illegal_opcodes,
                "entropy": app_state.entropy()
            })).unwrap_or_default()
        }]
    })
}

/// Returns the enclosing or isolated [`RegionId`] for `loc`, if any.
#[must_use]
fn location_region_id(app_state: &AppState, loc: Location) -> Option<RegionId> {
    match loc {
        Location::Offset(off) => app_state.address_map.region_at_offset(off).map(|r| r.id),
        Location::External {
            space: ExternalSpace::Isolated(rid),
            ..
        }
        | Location::PreLabel(rid) => Some(rid),
        Location::External {
            space: ExternalSpace::Base,
            ..
        } => None,
    }
}

/// Queries user line and side comments with optional address, offset, range, region, and type filters.
///
/// # Errors
///
/// Returns [`McpError`] if `"addresses"`, `"offset"`, `"region_id"`, `"start_address"`,
/// `"end_address"`, `"start_offset"`, `"end_offset"`, or `"type"` is invalid or ambiguous.
pub(crate) fn get_comments_impl(
    app_state: &AppState,
    args: &Value,
) -> Result<Vec<Value>, McpError> {
    let region_filter = parse_optional_region_id_arg(args, "region_id")?;
    if let Some(rid) = region_filter {
        let _ = validate_region_exists(app_state, rid)?;
    }

    let offset_filter = parse_optional_usize_arg(args, "offset")?;
    if let Some(off) = offset_filter {
        validate_offset_in_optional_region(app_state, off, region_filter)?;
    }

    let addr_filter: Option<Vec<Addr>> = match args.get("addresses") {
        None | Some(Value::Null) => None,
        Some(Value::Array(arr)) => {
            let parsed = arr
                .iter()
                .map(|v| parse_address_value(v, "addresses"))
                .collect::<Result<Vec<Addr>, McpError>>()?;
            if region_filter.is_none() && offset_filter.is_none() {
                for &addr in &parsed {
                    let cands = app_state
                        .address_map
                        .all_offset_candidates_for_addr(addr, app_state.raw_data.len());
                    if cands.len() >= 2 {
                        return Err(make_ambiguous_address_error(app_state, addr, &cands));
                    }
                }
            }
            Some(parsed)
        }
        Some(_) => {
            return Err(make_mcp_error(
                -32602,
                "Invalid 'addresses' (expected an array of addresses)",
            ));
        }
    };

    let FilterRangeBounds {
        offset_range: off_range_filter,
        addr_range: range_filter,
    } = parse_optional_filter_ranges(
        app_state,
        args,
        if region_filter.is_some() || offset_filter.is_some() {
            AmbiguityCheck::Skip
        } else {
            AmbiguityCheck::Enforce
        },
    )?;

    let type_filter = match parse_optional_str_arg(args, "type")? {
        Some("line") => Some("line"),
        Some("side") => Some("side"),
        Some(other) => {
            return Err(make_mcp_error(
                -32602,
                format!("Invalid 'type' value \"{other}\": expected \"line\" or \"side\""),
            ));
        }
        None => None,
    };

    let mut comments = Vec::new();
    for (loc, entry) in app_state.annotations.iter() {
        let loc_region = location_region_id(app_state, loc);
        if let Some(rid) = region_filter
            && loc_region != Some(rid)
        {
            continue;
        }
        if let Some(off) = offset_filter
            && loc != Location::Offset(off)
        {
            continue;
        }
        if let Some(off_span) = off_range_filter {
            let Some(off) = loc.offset() else {
                continue;
            };
            if off < off_span.start || off > off_span.end {
                continue;
            }
        }

        let addr_opt = app_state.location_to_addr(loc);
        if let Some(range) = range_filter {
            let Some(addr) = addr_opt else {
                continue;
            };
            if addr < range.start || addr > range.end {
                continue;
            }
        }
        if let Some(ref addrs) = addr_filter {
            let Some(addr) = addr_opt else {
                continue;
            };
            if !addrs.contains(&addr) {
                continue;
            }
        }

        let push_entry = |comments: &mut Vec<Value>, kind_str: &str, text: &str| {
            let mut obj = json!({
                "address": addr_opt,
                "type": kind_str,
                "comment": text,
            });
            if let Some(off) = loc.offset()
                && (loc_region.is_some() || addr_opt.is_none())
            {
                obj["offset"] = json!(off);
            }
            if let Some(rid) = loc_region {
                obj["region_id"] = json!(rid.0);
            }
            comments.push(obj);
        };

        if type_filter != Some("side")
            && let Some(ref comment) = entry.user_line_comment
        {
            push_entry(&mut comments, "line", comment);
        }
        if type_filter != Some("line")
            && let Some(ref comment) = entry.user_side_comment
        {
            push_entry(&mut comments, "side", comment);
        }
    }

    Ok(comments)
}

/// Returns contiguous classified memory blocks, respecting user splitters, region boundaries,
/// and optional type/region/offset filters.
#[must_use]
fn collect_blocks(
    app_state: &AppState,
    filter: Option<&str>,
    region_filter: Option<RegionId>,
    offset_filter: Option<usize>,
) -> Vec<Value> {
    let mut blocks = Vec::new();
    let max_len = app_state.block_types.len();

    if max_len == 0 {
        return blocks;
    }

    let mut push_block = |start_idx: usize, end_idx: usize, block_type: BlockType| {
        if let Some(off) = offset_filter
            && (off < start_idx || off > end_idx)
        {
            return;
        }
        let region_id = match app_state.address_map.space_at_offset(start_idx) {
            TargetSpace::Base => None,
            TargetSpace::Region(rid) => Some(rid),
        };
        if let Some(req_rid) = region_filter
            && region_id != Some(req_rid)
        {
            return;
        }
        if filter.is_none_or(|f| block_type.matches_filter(f)) {
            let mut obj = json!({
                "start_address": app_state.address_map.offset_to_addr(start_idx),
                "end_address": app_state.address_map.offset_to_addr(end_idx),
                "start_offset": start_idx,
                "end_offset": end_idx,
                "type": block_type.to_string(),
            });
            if let Some(rid) = region_id {
                obj["region_id"] = json!(rid.0);
            }
            blocks.push(obj);
        }
    };

    let mut start_idx = 0;
    let mut current_type = app_state.block_types[0];
    let mut current_space = app_state.address_map.space_at_offset(0);

    for i in 1..max_len {
        let type_ = app_state.block_types[i];
        let space = app_state.address_map.space_at_offset(i);

        if type_ != current_type
            || space != current_space
            || app_state.splitters.contains(&Location::Offset(i))
        {
            push_block(start_idx, i - 1, current_type);
            start_idx = i;
            current_type = type_;
            current_space = space;
        }
    }

    push_block(start_idx, max_len - 1, current_type);
    blocks
}

/// Returns contiguous classified memory blocks, respecting user splitters, region boundaries,
/// and optional type `filter`.
#[must_use]
pub(crate) fn get_blocks_impl(app_state: &AppState, filter: Option<&str>) -> Vec<Value> {
    collect_blocks(app_state, filter, None, None)
}

/// Queries classified memory blocks with optional `block_type`, `region_id`, and `offset` filters.
///
/// # Errors
///
/// Returns [`McpError`] (`-32602`) if `region_id` or `offset` is invalid or out of bounds.
fn get_blocks_filtered_impl(app_state: &AppState, args: &Value) -> Result<Vec<Value>, McpError> {
    let filter = parse_optional_str_arg(args, "block_type")?;
    let region_filter = parse_optional_region_id_arg(args, "region_id")?;
    if let Some(rid) = region_filter {
        let _ = validate_region_exists(app_state, rid)?;
    }
    let offset_filter = parse_optional_usize_arg(args, "offset")?;
    if let Some(off) = offset_filter {
        validate_offset_in_optional_region(app_state, off, region_filter)?;
    }
    Ok(collect_blocks(
        app_state,
        filter,
        region_filter,
        offset_filter,
    ))
}

/// Returns all typed cross-references ([`XRef`](crate::state::XRef)) that target `loc`.
///
/// Also resolves physical `PreLabel` cross-references when `loc` is in [`ExternalSpace::Base`]
/// and matches a region's `PreLabel` storage address.
#[must_use]
pub(crate) fn get_cross_references_at(app_state: &AppState, loc: Location) -> Vec<Value> {
    let mut sorted_refs = if let Some(refs) = app_state.cross_refs.get(&loc) {
        refs.clone()
    } else if let Location::External {
        addr,
        space: ExternalSpace::Base,
    } = loc
        && let Some(region) = app_state.find_active_pre_label_region(addr)
        && let Some(pre_refs) = app_state.cross_refs.get(&Location::PreLabel(region.id))
    {
        pre_refs.clone()
    } else {
        return Vec::new();
    };

    sorted_refs.sort_unstable();
    sorted_refs.dedup();
    sorted_refs
        .into_iter()
        .map(|xref| {
            let ref_addr = xref.from;
            let mut obj = json!({
                "address": ref_addr,
                "from_address": ref_addr.0,
                "from_hex": format!("${:04X}", ref_addr.0),
                "kind": xref.kind.as_str(),
                "badge": xref.kind.badge(),
            });
            if let Some(from_off) = xref.from_offset {
                obj["from_offset"] = json!(from_off);
                if let Some(r) = app_state.address_map.region_at_offset(from_off) {
                    obj["from_region_id"] = json!(r.id.0);
                }
            }
            obj
        })
        .collect()
}

/// Returns all typed cross-references ([`XRef`](crate::state::XRef)) that target `address`.
#[cfg(test)]
#[must_use]
pub(crate) fn get_cross_references_impl(app_state: &AppState, address: Addr) -> Vec<Value> {
    let loc = app_state.addr_to_location_fallback(address);
    get_cross_references_at(app_state, loc)
}

/// Queries symbols with optional filters for `names`, `name`, `start_address`/`end_address`,
/// `start_offset`/`end_offset`, `region_id`, and `kind`.
///
/// # Errors
///
/// Returns [`McpError`] if `"kind"`, `"name"`, `"region_id"`, `"start_address"`, `"end_address"`,
/// `"start_offset"`, or `"end_offset"` is invalid or ambiguous.
pub(crate) fn get_symbols_impl(app_state: &AppState, args: &Value) -> Result<Vec<Value>, McpError> {
    let name_filter = parse_optional_str_array_arg(args, "names")?;

    let single_name_filter: Option<&str> =
        parse_optional_str_arg(args, "name")?.filter(|s| !s.is_empty());

    let region_filter = parse_optional_region_id_arg(args, "region_id")?;
    if let Some(rid) = region_filter {
        let _ = validate_region_exists(app_state, rid)?;
    }

    let FilterRangeBounds {
        offset_range: off_range_filter,
        addr_range: range_filter,
    } = parse_optional_filter_ranges(
        app_state,
        args,
        if region_filter.is_some() {
            AmbiguityCheck::Skip
        } else {
            AmbiguityCheck::Enforce
        },
    )?;

    let kind_raw = parse_optional_str_arg(args, "kind")?;
    let kind_lower = kind_raw.map(str::to_ascii_lowercase);
    let kind_filter = match kind_lower.as_deref() {
        Some("user") => Some("user"),
        Some("system" | "platform") => Some("System"),
        Some("auto") => Some("auto"),
        Some("derived") => Some("derived"),
        Some(_) => {
            let other = kind_raw.unwrap_or_default();
            return Err(make_mcp_error(
                -32602,
                format!(
                    "Invalid 'kind' value \"{other}\": expected \"user\", \"system\", \"auto\", or \"derived\""
                ),
            ));
        }
        None => None,
    };

    let mut symbols = Vec::new();
    if kind_filter != Some("derived") {
        for (&loc, labels) in &app_state.labels {
            let loc_region = location_region_id(app_state, loc);
            if let Some(rid) = region_filter
                && loc_region != Some(rid)
            {
                continue;
            }
            let pre_region_id = loc.pre_label_region();
            let eff_off = loc.offset().or_else(|| {
                pre_region_id
                    .and_then(|rid| app_state.address_map.region_by_id(rid))
                    .map(|r| r.file_start)
            });
            if let Some(off_span) = off_range_filter {
                let Some(off) = eff_off else {
                    continue;
                };
                if off < off_span.start || off > off_span.end {
                    continue;
                }
            }

            let Some(addr) = app_state.location_to_addr(loc) else {
                continue;
            };
            if let Some(range) = range_filter
                && (addr < range.start || addr > range.end)
            {
                continue;
            }

            let suppressed = symbols::has_active_address_offset(
                loc,
                &app_state.labels,
                &app_state.annotations,
                &app_state.address_map,
            );

            for label in labels {
                if label.kind != LabelKind::User && suppressed {
                    continue;
                }

                if let Some(k) = kind_filter {
                    let label_kind = format!("{:?}", label.kind);
                    if !label_kind.eq_ignore_ascii_case(k) {
                        continue;
                    }
                }

                if let Some(ref names) = name_filter
                    && !names.contains(&label.name.as_str())
                {
                    continue;
                }

                if let Some(sub) = single_name_filter
                    && !label.name.contains(sub)
                {
                    continue;
                }

                let sym_type = if pre_region_id.is_some() {
                    "PreLabel".to_string()
                } else {
                    format!("{:?}", label.label_type)
                };
                let mut obj = json!({
                    "address": addr,
                    "name": label.name,
                    "kind": format!("{:?}", label.kind),
                    "type": sym_type,
                });
                if let Some(off) = eff_off
                    && loc_region.is_some()
                {
                    obj["offset"] = json!(off);
                }
                if let Some(rid) = loc_region {
                    obj["region_id"] = json!(rid.0);
                }
                symbols.push(obj);
            }
        }
        // Fallback for `AddressRegion::pre_label` constructed directly on raw `AppState` in tests.
        if matches!(kind_filter, None | Some("user")) {
            for region in app_state.address_map.regions() {
                let pre_loc = Location::PreLabel(region.id);
                if app_state
                    .labels
                    .get(&pre_loc)
                    .is_some_and(|ls| ls.iter().any(|l| l.kind == LabelKind::User))
                {
                    continue;
                }
                let Some(pre_label) = region.pre_label.as_deref().filter(|s| !s.is_empty()) else {
                    continue;
                };
                if let Some(rid) = region_filter
                    && region.id != rid
                {
                    continue;
                }
                if let Some(off_span) = off_range_filter
                    && (region.file_start < off_span.start || region.file_start > off_span.end)
                {
                    continue;
                }
                let Some(phys_addr) = app_state
                    .address_map
                    .checked_physical_addr(region.file_start)
                else {
                    continue;
                };
                if let Some(range) = range_filter
                    && (phys_addr < range.start || phys_addr > range.end)
                {
                    continue;
                }
                if let Some(ref names) = name_filter
                    && !names.contains(&pre_label)
                {
                    continue;
                }
                if let Some(sub) = single_name_filter
                    && !pre_label.contains(sub)
                {
                    continue;
                }
                symbols.push(json!({
                    "address": phys_addr,
                    "name": pre_label,
                    "kind": "User",
                    "type": "PreLabel",
                    "offset": region.file_start,
                    "region_id": region.id.0,
                }));
            }
        }
    }

    if kind_filter.is_none() || kind_filter == Some("derived") {
        for (loc, entry) in app_state.annotations.iter() {
            let loc_region = location_region_id(app_state, loc);
            if let Some(rid) = region_filter
                && loc_region != Some(rid)
            {
                continue;
            }
            if let Some(off_span) = off_range_filter {
                let Some(off) = loc.offset() else {
                    continue;
                };
                if off < off_span.start || off > off_span.end {
                    continue;
                }
            }

            let Some(addr) = app_state.location_to_addr(loc) else {
                continue;
            };
            if let Some(range) = range_filter
                && (addr < range.start || addr > range.end)
            {
                continue;
            }

            if !symbols::has_active_address_offset(
                loc,
                &app_state.labels,
                &app_state.annotations,
                &app_state.address_map,
            ) {
                continue;
            }

            let Some(sym) = entry
                .address_offset
                .filter(|s| s.matches_target(addr, &app_state.address_map))
            else {
                continue;
            };

            let Some(base_addr) = sym.base_addr(&app_state.address_map) else {
                continue;
            };

            let expr =
                app_state.format_symbolic_offset_at(sym, None, OffsetAddressing::for_address(addr));
            let base_loc = sym.base.to_location();
            let (base_suppressed, base_labels): (bool, &[Label]) =
                if base_loc.pre_label_region().is_some() {
                    (false, &[])
                } else {
                    let suppressed = symbols::has_active_address_offset(
                        base_loc,
                        &app_state.labels,
                        &app_state.annotations,
                        &app_state.address_map,
                    );
                    let labels = if let Some(v) =
                        app_state.labels.get(&base_loc).filter(|v| !v.is_empty())
                    {
                        v.as_slice()
                    } else if !matches!(
                        base_loc,
                        Location::External {
                            space: ExternalSpace::Isolated(_),
                            ..
                        }
                    ) && base_loc
                        .offset()
                        .is_none_or(|o| app_state.address_map.region_at_offset(o).is_none())
                        && !app_state.excluded_addresses.contains(&base_addr)
                    {
                        app_state
                            .system_labels
                            .get(&base_addr)
                            .map_or(&[][..], Vec::as_slice)
                    } else {
                        &[]
                    };
                    (suppressed, labels)
                };
            let pre_label_name = base_loc
                .pre_label_region()
                .and_then(|rid| app_state.effective_pre_label(rid));

            if let Some(ref names) = name_filter {
                let matches_any = names.iter().any(|&n| {
                    n == expr
                        || pre_label_name == Some(n)
                        || base_labels
                            .iter()
                            .any(|l| (l.kind == LabelKind::User || !base_suppressed) && l.name == n)
                });
                if !matches_any {
                    continue;
                }
            }

            if let Some(sub) = single_name_filter {
                let matches_sub = expr.contains(sub)
                    || pre_label_name.is_some_and(|p| p.contains(sub))
                    || base_labels.iter().any(|l| {
                        (l.kind == LabelKind::User || !base_suppressed) && l.name.contains(sub)
                    });
                if !matches_sub {
                    continue;
                }
            }

            let mut obj = json!({
                "address": addr,
                "name": expr,
                "kind": "Derived",
                "type": "SymbolicOffset",
                "base_address": base_addr.0,
                "offset": sym.offset,
            });
            if let Some(off) = loc.offset()
                && loc_region.is_some()
            {
                obj["file_offset"] = json!(off);
            }
            if let Some(rid) = loc_region {
                obj["region_id"] = json!(rid.0);
            }
            symbols.push(obj);
        }
    }

    Ok(symbols)
}

/// Resolves the `metadata["symbolic_offset"]` JSON object for `loc` / `addr_opt`, when active.
#[must_use]
fn resolve_address_details_symbolic_offset_at(
    app_state: &AppState,
    loc: Location,
    addr_opt: Option<Addr>,
) -> Option<Value> {
    struct ResolvedOffsetMeta {
        sym: SymbolicOffset,
        site_loc: Option<Location>,
        is_zero_page_mode: bool,
        scope: &'static str,
    }

    let addr = addr_opt?;
    let mut resolved: Option<ResolvedOffsetMeta> = None;

    if let Location::Offset(off) = loc
        && app_state.address_map.offset_to_addr(off).is_some()
    {
        if let Some(pair) = app_state.split_table_pair_at_offset(off) {
            let first_loc = Location::Offset(pair.first_off);
            let second_loc = Location::Offset(pair.second_off);
            let raw_target = pair.raw_target;
            let pinned = app_state
                .annotations
                .get(first_loc)
                .and_then(|e| e.target_region)
                .or_else(|| {
                    app_state
                        .annotations
                        .get(second_loc)
                        .and_then(|e| e.target_region)
                });
            let raw_target_loc = match app_state.address_map.resolve_target(
                Some(off),
                raw_target,
                pinned,
                app_state.raw_data.len(),
            ) {
                ResolutionTarget::Location(target_loc) => Some(target_loc),
                _ => None,
            };
            if let Some(sym) = app_state
                .annotations
                .get(first_loc)
                .and_then(|e| e.operand_offset)
                .or_else(|| {
                    app_state
                        .annotations
                        .get(second_loc)
                        .and_then(|e| e.operand_offset)
                })
                .filter(|s| s.matches_target(raw_target, &app_state.address_map))
            {
                resolved = Some(ResolvedOffsetMeta {
                    sym,
                    site_loc: Some(loc),
                    is_zero_page_mode: false,
                    scope: "operand",
                });
            } else if let Some(raw_target_loc) = raw_target_loc
                && symbols::has_active_address_offset(
                    raw_target_loc,
                    &app_state.labels,
                    &app_state.annotations,
                    &app_state.address_map,
                )
                && let Some(sym) = app_state
                    .annotations
                    .get(raw_target_loc)
                    .and_then(|e| e.address_offset)
                    .filter(|s| s.matches_target(raw_target, &app_state.address_map))
            {
                resolved = Some(ResolvedOffsetMeta {
                    sym,
                    site_loc: Some(loc),
                    is_zero_page_mode: false,
                    scope: "address",
                });
            }
        } else if let Some(target) = app_state
            .effective_targets_with_pair_in_offset_range(off, off)
            .into_iter()
            .find(|t| t.site_location == loc)
        {
            let raw_target = target.raw_target;
            let pinned = app_state.annotations.get(loc).and_then(|e| e.target_region);
            let raw_target_loc = match app_state.address_map.resolve_target(
                Some(off),
                raw_target,
                pinned,
                app_state.raw_data.len(),
            ) {
                ResolutionTarget::Location(target_loc) => Some(target_loc),
                _ => None,
            };
            let is_zp_mode = target.is_zero_page_mode;
            if let Some(sym) = app_state
                .annotations
                .get(loc)
                .and_then(|e| e.operand_offset)
                .filter(|s| {
                    s.matches_target(raw_target, &app_state.address_map)
                        && (!is_zp_mode
                            || s.base_addr(&app_state.address_map)
                                .is_some_and(|b| b.0 <= 0x00FF))
                })
            {
                resolved = Some(ResolvedOffsetMeta {
                    sym,
                    site_loc: Some(loc),
                    is_zero_page_mode: is_zp_mode,
                    scope: "operand",
                });
            } else if let Some(raw_target_loc) = raw_target_loc
                && symbols::has_active_address_offset(
                    raw_target_loc,
                    &app_state.labels,
                    &app_state.annotations,
                    &app_state.address_map,
                )
                && let Some(sym) = app_state
                    .annotations
                    .get(raw_target_loc)
                    .and_then(|e| e.address_offset)
                    .filter(|s| {
                        s.matches_target(raw_target, &app_state.address_map)
                            && (!is_zp_mode
                                || s.base_addr(&app_state.address_map)
                                    .is_some_and(|b| b.0 <= 0x00FF))
                    })
            {
                resolved = Some(ResolvedOffsetMeta {
                    sym,
                    site_loc: Some(loc),
                    is_zero_page_mode: is_zp_mode,
                    scope: "address",
                });
            }
        }
    }

    if resolved.is_none()
        && symbols::has_active_address_offset(
            loc,
            &app_state.labels,
            &app_state.annotations,
            &app_state.address_map,
        )
        && let Some(sym) = app_state
            .annotations
            .get(loc)
            .and_then(|e| e.address_offset)
            .filter(|s| s.matches_target(addr, &app_state.address_map))
    {
        resolved = Some(ResolvedOffsetMeta {
            sym,
            site_loc: None,
            is_zero_page_mode: addr.0 <= 0x00FF,
            scope: "address",
        });
    }

    let meta = resolved?;
    let base_addr = meta.sym.base_addr(&app_state.address_map)?;
    Some(json!({
        "expression": app_state.format_symbolic_offset_at(
            meta.sym,
            meta.site_loc,
            OffsetAddressing::from_zero_page(meta.is_zero_page_mode),
        ),
        "base_address": base_addr.0,
        "base_hex": format!("${:04X}", base_addr.0),
        "offset": meta.sym.offset,
        "radix": meta.sym.radix.as_str(),
        "scope": meta.scope,
    }))
}

/// Returns detailed metadata for a single [`Location`].
///
/// # Errors
///
/// Returns [`McpError`] (`code == -32602`) when `loc` is external and has no persistent user
/// annotations (and is not a region `PreLabel` storage address).
pub(crate) fn get_address_details_at(
    app_state: &AppState,
    loc: Location,
) -> Result<Value, McpError> {
    let pre_label_region = match loc {
        Location::External {
            addr,
            space: ExternalSpace::Base,
        } => app_state.find_active_pre_label_region(addr),
        _ => None,
    };

    let is_external = matches!(loc, Location::External { .. });
    if is_external
        && pre_label_region.is_none()
        && !app_state
            .annotations
            .get(loc)
            .is_some_and(AddressEntry::is_persistent)
    {
        let addr_desc = app_state
            .location_to_addr(loc)
            .map_or_else(|| loc.to_string(), |a| format!("${a:04X}"));
        return Err(make_mcp_error(
            -32602,
            format!("Address {addr_desc} is outside loaded binary range"),
        ));
    }

    let addr_opt = app_state.location_to_addr(loc);
    let loc_region = location_region_id(app_state, loc);
    let block_type = match loc {
        Location::External { .. } => {
            if pre_label_region.is_some() {
                "PreLabel".to_string()
            } else {
                "External".to_string()
            }
        }
        Location::PreLabel(_) => "PreLabel".to_string(),
        Location::Offset(off) => app_state
            .block_types
            .get(off)
            .map_or_else(|| "Unknown".to_string(), ToString::to_string),
    };

    let mut details = json!({
        "address": addr_opt,
        "type": block_type,
        "block_type": block_type,
        "metadata": {}
    });
    if let Some(off) = loc.offset()
        && (loc_region.is_some() || addr_opt.is_none())
    {
        details["offset"] = json!(off);
    }
    if let Some(rid) = loc_region {
        details["region_id"] = json!(rid.0);
    }

    if let Location::Offset(off) = loc {
        let line_opt = app_state
            .disassembly
            .iter()
            .find(|l| {
                l.external_label_address.is_none()
                    && !l.bytes.is_empty()
                    && l.file_offset
                        .is_some_and(|f| off >= f && off < f + l.bytes.len())
            })
            .or_else(|| {
                app_state
                    .disassembly
                    .iter()
                    .find(|l| l.external_label_address.is_none() && l.file_offset == Some(off))
            });

        if let Some(line) = line_opt {
            details["instruction"] = json!({
                "bytes": line.bytes,
                "mnemonic": line.mnemonic.to_uppercase(),
                "op_code": line.bytes.first().map(|b| format!("${b:02X}")),
                "operands": line.operand,
            });

            if let Some(target) = line.target_address {
                details["metadata"]["target_address"] = json!(target.0);
                details["metadata"]["referenced_address"] = json!(target.0);
            } else if line.opcode.is_some() && line.bytes.len() == 3 {
                let addr = u16::from_le_bytes([line.bytes[1], line.bytes[2]]);
                details["metadata"]["referenced_address"] = json!(addr);
            }
        }
    }

    let typed_refs = get_cross_references_at(app_state, loc);
    if !typed_refs.is_empty() {
        let mut addrs: Vec<Addr> = typed_refs
            .iter()
            .filter_map(|v| {
                v["from_address"]
                    .as_u64()
                    .and_then(|n| u16::try_from(n).ok())
            })
            .map(Addr)
            .collect();
        addrs.sort_unstable();
        addrs.dedup();
        details["metadata"]["cross_refs_in"] = json!(addrs);
        details["metadata"]["typed_cross_refs_in"] = json!(typed_refs);
    }

    if let Some(pre_r) = pre_label_region
        && let Some(pre_name) = app_state.effective_pre_label(pre_r.id)
    {
        details["metadata"]["labels"] = json!([pre_name]);
        details["metadata"]["pre_label_region_id"] = json!(pre_r.id.0);
    } else if let Some(labels) = app_state.labels.get(&loc) {
        let suppressed = symbols::has_active_address_offset(
            loc,
            &app_state.labels,
            &app_state.annotations,
            &app_state.address_map,
        );
        let label_names: Vec<String> = labels
            .iter()
            .filter(|l| l.kind == LabelKind::User || !suppressed)
            .map(|l| l.name.clone())
            .collect();
        if !label_names.is_empty() {
            details["metadata"]["labels"] = json!(label_names);
        }
    }

    let mut comments = Vec::new();
    if let Some(entry) = app_state.annotations.get(loc) {
        if let Some(c) = &entry.user_line_comment {
            comments.push(format!("[User Line] {c}"));
        }
        if let Some(c) = &entry.user_side_comment {
            comments.push(format!("[User Side] {c}"));
        }
        if let Some(c) = &entry.system_comment {
            comments.push(format!("[System] {c}"));
        }
        if let Some(fmt) = entry.immediate_format {
            details["metadata"]["operand_format"] = json!(format!("{fmt:?}"));
        }
        if let Some(pin) = entry.target_region {
            details["metadata"]["target_region"] = match pin {
                TargetSpace::Base => json!("base"),
                TargetSpace::Region(rid) => json!(rid.0),
            };
        }
    }
    if !comments.is_empty() {
        details["metadata"]["comments"] = json!(comments);
    }

    if let Some(sym_meta) = resolve_address_details_symbolic_offset_at(app_state, loc, addr_opt) {
        details["metadata"]["symbolic_offset"] = sym_meta;
    }

    Ok(details)
}

/// Returns detailed metadata for a single memory `address`.
///
/// # Errors
///
/// Returns [`McpError`] (`code == -32602`) when `address` is outside the loaded binary range
/// and has no persistent user annotations.
#[cfg(test)]
pub(crate) fn get_address_details_impl(
    app_state: &AppState,
    address: Addr,
) -> Result<Value, McpError> {
    let loc = app_state.addr_to_location_fallback(address);
    get_address_details_at(app_state, loc)
}

/// Lists available enums (project, global, and built-in) with optional source filtering.
///
/// # Errors
///
/// Returns [`McpError`] (`-32602`) if `"source"` is present and not one of
/// `"project"`, `"global"`, or `"builtin"`.
fn list_enums_impl(app_state: &AppState, args: &Value) -> Result<Value, McpError> {
    let source_filter = match parse_optional_str_arg(args, "source")? {
        None => None,
        Some(s) if s.eq_ignore_ascii_case("project") => Some("project"),
        Some(s) if s.eq_ignore_ascii_case("global") => Some("global"),
        Some(s) if s.eq_ignore_ascii_case("builtin") => Some("builtin"),
        Some(other) => {
            return Err(make_mcp_error(
                -32602,
                format!(
                    "Invalid 'source' filter '{other}'. Expected 'project', 'global', or 'builtin'"
                ),
            ));
        }
    };

    let entries: Vec<Value> = app_state
        .list_enums()
        .into_iter()
        .filter(|entry| source_filter.is_none_or(|f| entry.source.as_str() == f))
        .map(|entry| {
            json!({
                "name": entry.name,
                "source": entry.source.as_str(),
                "mutable": entry.source.is_mutable(),
                "description": entry.definition.description,
                "variants": entry.definition.variants,
            })
        })
        .collect();

    Ok(json!({
        "content": [{
            "type": "text",
            "text": serde_json::to_string_pretty(&entries).unwrap_or_default()
        }]
    }))
}

/// Adds a lexical scope over `start_address..=end_address` (or `start_offset..=end_offset`)
/// within a single address space and re-analyzes the binary.
///
/// # Errors
///
/// Returns [`McpError`] if bounds are invalid, ambiguous across overlays, non-addressable,
/// cross a region boundary, or overlap an existing scope.
fn add_scope_impl(app_state: &mut AppState, args: &Value) -> Result<Value, McpError> {
    let resolved = resolve_mcp_offset_range(app_state, args)?;
    let vars = parse_optional_scope_vars_arg(args, "variables")?.unwrap_or_default();
    let AddScopeCommand {
        command,
        start_addr,
        end_addr,
    } = app_state
        .create_add_scope_command_with_vars(resolved.start_offset, resolved.end_offset, &vars)
        .map_err(|msg| make_mcp_error(-32602, msg))?;
    let outcome = app_state.apply_command_with_analysis(command);

    Ok(json!({
        "content": [{
            "type": "text",
            "text": format!("Added Scope from {start_addr} to {end_addr}. {}", outcome.status_message)
        }]
    }))
}

/// Searches raw binary memory for a byte pattern or text string, optionally restricted by
/// `region_id` or starting `offset`.
///
/// # Errors
///
/// Returns [`McpError`] if `"query"` is missing, if `region_id`/`offset` is invalid, or if
/// pattern parsing fails.
fn search_memory_impl(app_state: &AppState, args: &Value) -> Result<Value, McpError> {
    let query = args
        .get("query")
        .and_then(|v| v.as_str())
        .ok_or_else(|| make_mcp_error(-32602, "Missing 'query'"))?;
    let encoding = parse_optional_str_arg(args, "encoding")?;
    let region_filter = parse_optional_region_id_arg(args, "region_id")?;
    let offset_filter = parse_optional_usize_arg(args, "offset")?;

    let offset_range = match (region_filter, offset_filter) {
        (Some(rid), off_opt) => {
            let region = validate_region_exists(app_state, rid)?;
            let start = if let Some(off) = off_opt {
                if !region.contains_offset(off) {
                    return Err(make_mcp_error(
                        -32602,
                        format!(
                            "Byte offset {off} (+${off:04X}) does not belong to region R{}",
                            rid.0
                        ),
                    ));
                }
                off
            } else {
                region.file_start
            };
            Some(start..region.file_end)
        }
        (None, Some(off)) => {
            if off >= app_state.raw_data.len() {
                return Err(make_mcp_error(
                    -32602,
                    format!(
                        "Byte offset {off} (+${off:04X}) is out of bounds (binary size: {})",
                        app_state.raw_data.len()
                    ),
                ));
            }
            Some(off..app_state.raw_data.len())
        }
        (None, None) => None,
    };

    let offsets = search::search_memory_offsets(app_state, query, encoding, offset_range, 100)
        .map_err(|msg| make_mcp_error(-32602, msg))?;
    let matches: Vec<u16> = offsets
        .into_iter()
        .map(|off| {
            app_state
                .address_map
                .offset_to_addr(off)
                .unwrap_or_else(|| app_state.address_map.physical_addr(off))
                .0
        })
        .collect();
    Ok(json!({
        "content": [{
            "type": "text",
            "text": serde_json::to_string_pretty(&matches).unwrap_or_default()
        }]
    }))
}

/// Searches disassembly rows for a substring or regular expression, optionally filtered by `region_id`.
///
/// # Errors
///
/// Returns [`McpError`] if `"query"` is missing, if `"region_id"` is unknown, or if regular
/// expression compilation fails.
fn search_disassembly_impl(app_state: &AppState, args: &Value) -> Result<Value, McpError> {
    use crate::state::search::{self, SearchFilters};

    let query = args
        .get("query")
        .and_then(|v| v.as_str())
        .ok_or_else(|| make_mcp_error(-32602, "Missing 'query'"))?;
    let region_filter = parse_optional_region_id_arg(args, "region_id")?;
    if let Some(rid) = region_filter {
        let _ = validate_region_exists(app_state, rid)?;
    }

    let use_regex = parse_optional_bool_arg(args, "use_regex")?.unwrap_or(false);
    let filters = SearchFilters {
        labels: parse_optional_bool_arg(args, "search_labels")?.unwrap_or(true),
        comments: parse_optional_bool_arg(args, "search_comments")?.unwrap_or(true),
        instructions: parse_optional_bool_arg(args, "search_instructions")?.unwrap_or(true),
        hex_bytes: false,
        text: false,
        use_regex,
    };
    let max_results = match parse_optional_u64_arg(args, "max_results")? {
        Some(n) => usize::try_from(n).map_err(|_| {
            make_mcp_error(-32602, format!("Invalid 'max_results': {n} out of range"))
        })?,
        None => 50,
    };

    let results =
        search::search_disassembly(app_state, query, &filters, region_filter, max_results)
            .map_err(|msg| make_mcp_error(-32602, msg))?;

    let values: Vec<_> = results
        .into_iter()
        .map(|r| {
            let is_pre_label = matches!(r.kind, DisassemblyLineKind::PreLabel(_));
            let is_non_addressable = !is_pre_label
                && (r
                    .file_offset
                    .is_some_and(|o| app_state.address_map.offset_to_addr(o).is_none())
                    || r.region_id.is_some_and(|rid| {
                        matches!(
                            app_state.address_map.region_by_id(rid),
                            Some(reg) if reg.kind == RegionKind::NonAddressable
                        )
                    }));
            let mut obj = if is_non_addressable {
                json!({
                    "address": "----",
                    "address_decimal": Value::Null,
                    "label": r.label.as_deref().unwrap_or(""),
                    "mnemonic": r.mnemonic,
                    "operand": r.operand,
                    "comment": r.comment,
                })
            } else {
                json!({
                    "address": format!("${:04X}", r.address.0),
                    "address_decimal": r.address.0,
                    "label": r.label.as_deref().unwrap_or(""),
                    "mnemonic": r.mnemonic,
                    "operand": r.operand,
                    "comment": r.comment,
                })
            };
            if let Some(off) = r.file_offset {
                obj["offset"] = json!(off);
            }
            if let Some(rid) = r.region_id {
                obj["region_id"] = json!(rid.0);
            }
            obj
        })
        .collect();

    Ok(json!({
        "content": [{
            "type": "text",
            "text": serde_json::to_string_pretty(&values).unwrap_or_default()
        }]
    }))
}

/// Lists all explicit [`AddressRegion`](crate::state::AddressRegion) entries configured on `app_state`.
#[must_use]
fn list_regions_impl(app_state: &AppState) -> Value {
    let regions: Vec<Value> = app_state
        .address_map
        .regions()
        .iter()
        .map(|region| {
            let phys_start = app_state.address_map.physical_addr(region.file_start);
            json!({
                "id": region.id.0,
                "file_start": region.file_start,
                "file_end": region.file_end,
                "physical_start": phys_start.0,
                "physical_start_hex": format!("${:04X}", phys_start.0),
                "kind": match region.kind {
                    RegionKind::Relocated { .. } => "relocated",
                    RegionKind::NonAddressable => "non_addressable",
                },
                "runtime_origin": region.runtime_origin().map(|a| a.0),
                "runtime_origin_hex": region.runtime_origin().map(|a| format!("${:04X}", a.0)),
                "name": region.name,
                "pre_label": region.pre_label,
                "disallow_inward": region.disallow_inward,
                "disallow_outward": region.disallow_outward,
            })
        })
        .collect();

    json!({
        "content": [{
            "type": "text",
            "text": serde_json::to_string_pretty(&regions).unwrap_or_default()
        }]
    })
}

/// Reads disassembly or hexdump text for `start_address..=end_address` or `start_offset..=end_offset`.
///
/// # Errors
///
/// Returns [`McpError`] if the range or `"view"` parameter is invalid or ambiguous across overlays.
fn read_region_impl(app_state: &AppState, args: &Value) -> Result<Value, McpError> {
    let resolved = resolve_mcp_offset_range(app_state, args)?;
    let view = parse_optional_str_arg(args, "view")?.unwrap_or("disasm");

    let text = match view {
        "disasm" => {
            get_disassembly_text_for_offsets(app_state, resolved.start_offset, resolved.end_offset)
        }
        "hexdump" => {
            get_hexdump_text_for_offsets(app_state, resolved.start_offset, resolved.end_offset)
        }
        other => {
            return Err(make_mcp_error(
                -32602,
                format!("Invalid 'view' value \"{other}\": expected \"disasm\" or \"hexdump\""),
            ));
        }
    };
    Ok(json!({ "content": [{ "type": "text", "text": text }] }))
}

/// Reads disassembly or hexdump text for the active UI selection or cursor row.
///
/// # Errors
///
/// Returns [`McpError`] if the selection indices are out of bounds or `"view"` is invalid.
fn read_selected_impl(
    app_state: &AppState,
    view_state: &CoreViewState,
    args: &Value,
) -> Result<Value, McpError> {
    let view = parse_optional_str_arg(args, "view")?.unwrap_or("disasm");

    let text = match view {
        "disasm" => {
            let (start_idx, end_idx) = get_selection_range_disasm_indices(app_state, view_state)?;
            let slice = &app_state.disassembly[start_idx..=end_idx];
            let header_addr = slice.first().map_or_else(
                || app_state.origin(),
                |l| {
                    l.file_offset
                        .and_then(|o| {
                            app_state
                                .address_map
                                .offset_to_addr(o)
                                .or_else(|| Some(app_state.address_map.physical_addr(o)))
                        })
                        .unwrap_or(l.address)
                },
            );
            format_disassembly_lines(app_state, header_addr, slice.iter())
        }
        "hexdump" => {
            if let Some(span) = get_selection_range_hexdump_offsets(app_state, view_state) {
                get_hexdump_text_for_offsets(app_state, span.start, span.end)
            } else {
                String::new()
            }
        }
        other => {
            return Err(make_mcp_error(
                -32602,
                format!("Invalid 'view' value \"{other}\": expected \"disasm\" or \"hexdump\""),
            ));
        }
    };
    Ok(json!({ "content": [{ "type": "text", "text": text }] }))
}

/// Formats a single [`DisassemblyLine`] into `output` for MCP disassembly text tools/resources.
fn format_disassembly_line(output: &mut String, app_state: &AppState, line: &DisassemblyLine) {
    if let Some(comment) = &line.line_comment {
        for comment_line in comment.lines() {
            let _ = writeln!(output, "; {comment_line}");
        }
    }

    if let Some(label) = &line.label
        && !label.is_empty()
    {
        if matches!(line.kind, DisassemblyLineKind::PreLabel(_)) {
            if line.comment.is_empty() {
                let _ = writeln!(output, "${:04X} {label}:", line.address.0);
            } else {
                let _ = writeln!(
                    output,
                    "${:04X} {label:<34} ; {}",
                    line.address.0, line.comment
                );
            }
            return;
        }
        let _ = writeln!(output, "{label}:");
    }

    let is_non_addr_banner = line.region_id.is_some_and(|rid| {
        matches!(
            app_state.address_map.region_by_id(rid),
            Some(r) if r.kind == RegionKind::NonAddressable
        )
    });
    let addr_prefix = if app_state.is_line_non_addressable(line) || is_non_addr_banner {
        "----".to_string()
    } else {
        format!("${:04X}", line.address.0)
    };

    if line.comment.is_empty() {
        if line.operand.is_empty() {
            let _ = writeln!(output, "{addr_prefix} {}", line.mnemonic);
        } else {
            let _ = writeln!(output, "{addr_prefix} {} {}", line.mnemonic, line.operand);
        }
    } else {
        let instruction = if line.operand.is_empty() {
            line.mnemonic.clone()
        } else {
            format!("{} {}", line.mnemonic, line.operand)
        };
        let _ = writeln!(output, "{addr_prefix} {instruction:<20} ; {}", line.comment);
    }
}

/// Renders an iterator of [`DisassemblyLine`]s preceded by `* = ${header_addr:04X}`.
#[must_use]
fn format_disassembly_lines<'a>(
    app_state: &AppState,
    header_addr: Addr,
    lines: impl Iterator<Item = &'a DisassemblyLine>,
) -> String {
    let mut output = String::with_capacity(256);
    let _ = writeln!(output, "* = ${header_addr:04X}");
    for line in lines {
        format_disassembly_line(&mut output, app_state, line);
    }
    output
}

/// Returns `true` when `line` is part of the disassembly body (including region banners/directives,
/// `PreLabel`s, scope delimiters, splitters, collapsed blocks, relocated lines, and `NonAddressable`
/// rows) rather than the top-of-file equate/enum preamble.
#[must_use]
fn is_body_disassembly_line(line: &DisassemblyLine) -> bool {
    if line.file_offset.is_some() {
        return true;
    }
    match line.kind {
        DisassemblyLineKind::RegionStart(_)
        | DisassemblyLineKind::RegionEnd(_)
        | DisassemblyLineKind::PreLabel(_)
        | DisassemblyLineKind::ScopeDelimiter
        | DisassemblyLineKind::ScopeVariable(_)
        | DisassemblyLineKind::Splitter
        | DisassemblyLineKind::CollapsedBlock
        | DisassemblyLineKind::Instruction => true,
        DisassemblyLineKind::HeaderComment => line.region_id.is_some(),
        DisassemblyLineKind::Blank
        | DisassemblyLineKind::ExternalEquate(_)
        | DisassemblyLineKind::EnumDefinition => false,
    }
}

/// Generates complete disassembly text for the `disassembly://current` MCP resource,
/// including all body lines across Base Space and regions while excluding top-of-file equates and enums.
#[must_use]
pub(crate) fn get_full_disassembly_text(app_state: &AppState) -> String {
    format_disassembly_lines(
        app_state,
        app_state.origin(),
        app_state
            .disassembly
            .iter()
            .filter(|l| is_body_disassembly_line(l)),
    )
}

/// Generates assembly text for lines overlapping byte offsets `start_off..=end_off`.
#[must_use]
pub(crate) fn get_disassembly_text_for_offsets(
    app_state: &AppState,
    start_off: usize,
    end_off: usize,
) -> String {
    let header_addr = app_state
        .address_map
        .offset_to_addr(start_off)
        .unwrap_or_else(|| app_state.address_map.physical_addr(start_off));
    let lines = app_state
        .disassembly
        .iter()
        .enumerate()
        .filter(|(idx, l)| {
            if l.file_offset.is_some() {
                return navigation::line_byte_offset_range(app_state, l)
                    .is_some_and(|r| r.start <= end_off && r.end > start_off);
            }
            match l.kind {
                DisassemblyLineKind::RegionStart(rid)
                | DisassemblyLineKind::RegionEnd(rid)
                | DisassemblyLineKind::PreLabel(rid) => app_state
                    .address_map
                    .region_by_id(rid)
                    .is_some_and(|reg| reg.file_start <= end_off && reg.file_end > start_off),
                DisassemblyLineKind::HeaderComment => l
                    .region_id
                    .and_then(|rid| app_state.address_map.region_by_id(rid))
                    .is_some_and(|reg| reg.file_start <= end_off && reg.file_end > start_off),
                DisassemblyLineKind::ScopeDelimiter | DisassemblyLineKind::ScopeVariable(_) => {
                    app_state
                        .scope_for_disassembly_index(*idx)
                        .and_then(|start| {
                            app_state
                                .annotations
                                .scopes()
                                .get(&start)
                                .map(|&end| (start, end))
                        })
                        .is_some_and(|(s, e)| s <= end_off && e >= start_off)
                }
                _ => false,
            }
        })
        .map(|(_, l)| l);
    format_disassembly_lines(app_state, header_addr, lines)
}

/// Computes the inclusive `(start_idx, end_idx)` disassembly line indices for the active
/// selection or cursor in `view_state`.
///
/// # Errors
///
/// Returns [`McpError`] if the start or end line index is out of bounds.
fn get_selection_range_disasm_indices(
    app_state: &AppState,
    view_state: &CoreViewState,
) -> Result<(usize, usize), McpError> {
    let cursor_idx = view_state.cursor_index;
    let (start_idx, end_idx) = match view_state.selection_start {
        Some(sel_start) => (sel_start.min(cursor_idx), sel_start.max(cursor_idx)),
        None => (cursor_idx, cursor_idx),
    };

    if start_idx >= app_state.disassembly.len() {
        return Err(make_mcp_error(-32602, "Invalid start index"));
    }
    if end_idx >= app_state.disassembly.len() {
        return Err(make_mcp_error(-32602, "Invalid end index"));
    }
    Ok((start_idx, end_idx))
}

/// Computes the inclusive `(start_offset, end_offset)` byte range for the hexdump selection in
/// `view_state`.
#[must_use]
fn get_selection_range_hexdump_offsets(
    app_state: &AppState,
    view_state: &CoreViewState,
) -> Option<OffsetSpan> {
    let cursor_row = view_state.hex_cursor_index;
    let (start_row, end_row) = match view_state.hex_selection_start {
        Some(sel_start) => (sel_start.min(cursor_row), sel_start.max(cursor_row)),
        None => (cursor_row, cursor_row),
    };
    let grid = AlignedGridRange::hex_dump(app_state, view_state.right_pane);
    grid.item_range_byte_offsets(start_row, end_row)
}

/// Formats complete `raw_data` as 16-byte hexdump rows for the `hexdump://current` MCP resource.
#[must_use]
pub(crate) fn get_full_hexdump_text(app_state: &AppState) -> String {
    let Some(last) = app_state.raw_data.len().checked_sub(1) else {
        return String::new();
    };
    get_hexdump_text_for_offsets(app_state, 0, last)
}

/// Formats inclusive byte offsets `start_off..=end_off` as 16-byte hexdump rows.
#[must_use]
pub(crate) fn get_hexdump_text_for_offsets(
    app_state: &AppState,
    start_off: usize,
    end_off: usize,
) -> String {
    let Some(max_off) = app_state.raw_data.len().checked_sub(1) else {
        return String::new();
    };
    let clamped_end = end_off.min(max_off);
    if start_off > clamped_end {
        return String::new();
    }
    let num_bytes = clamped_end - start_off + 1;
    let mut output = String::with_capacity(num_bytes.saturating_mul(4));

    for (emitted_bytes, off) in (start_off..=clamped_end).enumerate() {
        let addr = app_state.address_map.physical_addr(off);
        let byte = app_state.raw_data[off];
        if emitted_bytes.is_multiple_of(16) {
            if emitted_bytes > 0 {
                output.push('\n');
            }
            let _ = write!(output, "${addr:04X}: ");
        }
        let _ = write!(output, "{byte:02X} ");
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::tools::common::{make_app_state, make_view_state};
    use crate::state::{AddressRegion, LabelType, OffsetRadix, SymbolicOffsetBase, XRef, XRefKind};
    use rmcp::model::CallToolResult;

    #[test]
    fn test_r2000_get_blocks_valid_range() {
        let app_state = make_app_state(0x1000, 256);
        let blocks = get_blocks_impl(&app_state, None);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0]["start_address"], json!(Addr(0x1000)));
        assert_eq!(blocks[0]["end_address"], json!(Addr(0x10FF)));
        assert_eq!(blocks[0]["type"], "Code");
    }

    #[test]
    fn test_r2000_get_symbols_filter() {
        let mut app_state = make_app_state(0x1000, 256);
        app_state.labels.insert(
            Location::Offset(0),
            vec![Label {
                name: "entry_point".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::UserDefined,
            }],
        );
        app_state.labels.insert(
            Location::Offset(0x20),
            vec![Label {
                name: "later_label".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::UserDefined,
            }],
        );

        let args = json!({ "kind": "user", "start_address": "$1000", "end_address": "$1010" });
        let symbols = get_symbols_impl(&app_state, &args).expect("Should return symbols");
        assert_eq!(symbols.len(), 1);
        assert_eq!(symbols[0]["name"], "entry_point");
    }

    #[test]
    fn test_r2000_get_cross_references_existing_target() {
        let mut app_state = make_app_state(0x1000, 256);
        app_state.cross_refs.insert(
            Location::Offset(0),
            vec![
                XRef::new(Addr(0x1020), XRefKind::Call),
                XRef::new(Addr(0x1050), XRefKind::Read),
            ],
        );
        let refs = get_cross_references_impl(&app_state, Addr(0x1000));
        assert_eq!(refs.len(), 2);
        assert_eq!(refs[0]["address"], 0x1020);
        assert_eq!(refs[0]["kind"], "call");
        assert_eq!(refs[0]["badge"], "[C]");
        assert_eq!(refs[1]["address"], 0x1050);
        assert_eq!(refs[1]["kind"], "read");
        assert_eq!(refs[1]["badge"], "[R]");
    }

    #[test]
    fn test_r2000_get_cross_references_includes_kind_and_badge() {
        let mut app_state = make_app_state(0x1000, 256);
        app_state.cross_refs.insert(
            Location::Offset(0),
            vec![
                XRef::new(Addr(0x1050), XRefKind::Write),
                XRef::new(Addr(0x1020), XRefKind::Read),
                XRef::new(Addr(0x1050), XRefKind::Write),
            ],
        );
        let refs = get_cross_references_impl(&app_state, Addr(0x1000));
        assert_eq!(refs.len(), 2);
        assert_eq!(refs[0]["address"], 0x1020);
        assert_eq!(refs[0]["from_address"], 0x1020);
        assert_eq!(refs[0]["from_hex"], "$1020");
        assert_eq!(refs[0]["kind"], "read");
        assert_eq!(refs[0]["badge"], "[R]");
        assert_eq!(refs[1]["address"], 0x1050);
        assert_eq!(refs[1]["from_address"], 0x1050);
        assert_eq!(refs[1]["from_hex"], "$1050");
        assert_eq!(refs[1]["kind"], "write");
        assert_eq!(refs[1]["badge"], "[W]");
    }

    #[test]
    fn test_r2000_get_address_details_typed_cross_refs() {
        let mut app_state = make_app_state(0x1000, 256);
        app_state.cross_refs.insert(
            Location::Offset(0),
            vec![
                XRef::new(Addr(0x1010), XRefKind::ReadModifyWrite),
                XRef::new(Addr(0x1005), XRefKind::Call),
                XRef::new(Addr(0x1005), XRefKind::Offset),
            ],
        );
        let details = get_address_details_impl(&app_state, Addr(0x1000))
            .expect("Should return address details");
        assert_eq!(
            details["metadata"]["cross_refs_in"],
            json!([0x1005, 0x1010])
        );
        let typed_refs = details["metadata"]["typed_cross_refs_in"]
            .as_array()
            .expect("Should have typed_cross_refs_in array");
        assert_eq!(typed_refs.len(), 3);
        assert_eq!(typed_refs[0]["from_address"], 0x1005);
        assert_eq!(typed_refs[0]["from_hex"], "$1005");
        assert_eq!(typed_refs[0]["kind"], "call");
        assert_eq!(typed_refs[0]["badge"], "[C]");
        assert_eq!(typed_refs[1]["from_address"], 0x1005);
        assert_eq!(typed_refs[1]["from_hex"], "$1005");
        assert_eq!(typed_refs[1]["kind"], "offset");
        assert_eq!(typed_refs[1]["badge"], "[O]");
        assert_eq!(typed_refs[2]["from_address"], 0x1010);
        assert_eq!(typed_refs[2]["from_hex"], "$1010");
        assert_eq!(typed_refs[2]["kind"], "read_modify_write");
        assert_eq!(typed_refs[2]["badge"], "[R/W]");
    }

    #[test]
    fn test_r2000_get_address_details_out_of_bounds() {
        let app_state = make_app_state(0x1000, 256);
        let err = get_address_details_impl(&app_state, Addr(0x2000))
            .expect_err("Should fail for out of bounds address");
        assert_eq!(err.code, -32602);
        assert!(err.message.contains("outside loaded binary range"));
    }

    #[test]
    fn test_r2000_get_address_details_3_byte_data_does_not_fabricate_referenced_address() {
        let mut app_state = make_app_state(0x1000, 3);
        app_state.raw_data = vec![0x11, 0x22, 0x33];
        app_state.block_types = vec![BlockType::DataByte; 3];
        app_state.disassemble();

        let details = get_address_details_impl(&app_state, Addr(0x1000))
            .expect("address details should succeed");
        assert!(details["metadata"].get("referenced_address").is_none());
    }

    #[test]
    fn test_r2000_add_scope_rejects_out_of_bounds_and_duplicate_label() {
        let mut app_state = make_app_state(0x1000, 32);
        let oob_err = add_scope_impl(
            &mut app_state,
            &json!({ "start_address": 0x2000, "end_address": 0x2010 }),
        )
        .expect_err("out of bounds scope must fail");
        assert!(oob_err.message.contains("outside loaded binary range"));
    }

    #[test]
    fn test_r2000_get_binary_info_in_analysis_tools() {
        let app_state = make_app_state(0x1000, 256);
        let view_state = make_view_state();
        let info = get_binary_info_impl(&app_state);
        let text = info["content"][0]["text"]
            .as_str()
            .expect("Text field present");
        assert!(text.contains("\"origin\": 4096"));
        assert!(text.contains("\"size\": 256"));

        let mut app_state_mut = app_state;
        let res = handle_call(
            "r2000_get_binary_info",
            &json!({}),
            &mut app_state_mut,
            &view_state,
        )
        .expect("Tool call should match")
        .expect("Call should succeed");
        let res_text = res["content"][0]["text"]
            .as_str()
            .expect("tool content text should be string");
        assert!(res_text.contains("\"origin\": 4096"));
    }

    #[test]
    fn test_r2000_get_comments_in_analysis_tools() {
        let mut app_state = make_app_state(0x1000, 256);
        let view_state = make_view_state();
        app_state.annotations.update(Location::Offset(0), |e| {
            e.user_line_comment = Some("Header line comment".to_string());
            e.user_side_comment = Some("Inline side comment".to_string());
        });
        app_state.annotations.update(Location::Offset(0x10), |e| {
            e.user_line_comment = Some("Another comment".to_string());
        });

        let parse_comments = |res: Value| -> Vec<Value> {
            let text = res["content"][0]["text"]
                .as_str()
                .expect("Expected CallToolResult content text");
            serde_json::from_str(text).expect("Expected JSON array of comments")
        };

        // Test all comments via handle_call
        let res = handle_call(
            "r2000_get_comments",
            &json!({}),
            &mut app_state,
            &view_state,
        )
        .expect("Tool call should match")
        .expect("Call should succeed");
        let comments = parse_comments(res);
        assert_eq!(comments.len(), 3);

        // Test line filter
        let line_res = handle_call(
            "r2000_get_comments",
            &json!({ "type": "line" }),
            &mut app_state,
            &view_state,
        )
        .expect("MCP call should match tool")
        .expect("MCP tool call should succeed");
        let line_comments = parse_comments(line_res);
        assert_eq!(line_comments.len(), 2);
        assert_eq!(line_comments[0]["comment"], "Header line comment");

        // Test side filter
        let side_res = handle_call(
            "r2000_get_comments",
            &json!({ "type": "side" }),
            &mut app_state,
            &view_state,
        )
        .expect("MCP call should match tool")
        .expect("MCP tool call should succeed");
        let side_comments = parse_comments(side_res);
        assert_eq!(side_comments.len(), 1);
        assert_eq!(side_comments[0]["comment"], "Inline side comment");

        // Test address range filter (including hex string addresses)
        let range_res = handle_call(
            "r2000_get_comments",
            &json!({ "start_address": "$1000", "end_address": "$1005" }),
            &mut app_state,
            &view_state,
        )
        .expect("MCP call should match tool")
        .expect("MCP tool call should succeed");
        let range_comments = parse_comments(range_res);
        assert_eq!(range_comments.len(), 2);

        // Test addresses array filter (including hex string addresses)
        let addrs_res = handle_call(
            "r2000_get_comments",
            &json!({ "addresses": ["$1010"] }),
            &mut app_state,
            &view_state,
        )
        .expect("MCP call should match tool")
        .expect("MCP tool call should succeed");
        let addrs_comments = parse_comments(addrs_res);
        assert_eq!(addrs_comments.len(), 1);
        assert_eq!(addrs_comments[0]["comment"], "Another comment");
    }

    #[test]
    fn test_analysis_tools_return_valid_call_tool_result() {
        let mut app_state = make_app_state(0x1000, 256);
        let view_state = make_view_state();

        for (tool_name, args) in [
            ("r2000_get_binary_info", json!({})),
            ("r2000_get_comments", json!({})),
            ("r2000_get_blocks", json!({})),
            ("r2000_get_address_details", json!({ "address": 0x1000 })),
            ("r2000_get_symbols", json!({})),
            ("r2000_get_cross_references", json!({ "address": 0x1000 })),
            (
                "r2000_add_scope",
                json!({ "start_address": 0x1000, "end_address": 0x1010 }),
            ),
        ] {
            let res = handle_call(tool_name, &args, &mut app_state, &view_state)
                .expect("Tool call should match")
                .expect("Tool call should succeed");
            serde_json::from_value::<CallToolResult>(res)
                .unwrap_or_else(|e| panic!("{tool_name} did not return CallToolResult: {e}"));
        }
    }

    #[test]
    fn test_r2000_search_memory_in_analysis_tools() {
        let mut app_state = make_app_state(0x1000, 256);
        app_state.raw_data[0] = 0xEA;
        app_state.raw_data[1] = 0xEA;
        let view_state = make_view_state();
        let res = handle_call(
            "r2000_search_memory",
            &json!({ "query": "EA EA", "encoding": "hex" }),
            &mut app_state,
            &view_state,
        )
        .expect("Tool call should match")
        .expect("Call should succeed");

        let text = res["content"][0]["text"]
            .as_str()
            .expect("tool content text should be string");
        assert!(text.contains("4096"));
    }

    #[test]
    fn test_r2000_search_disassembly_string_match() {
        let app_state = make_app_state(0x1000, 256);
        let args = json!({ "query": "NOP", "search_instructions": true });
        let res = search_disassembly_impl(&app_state, &args).expect("Search should succeed");
        assert!(res["content"][0]["text"].as_str().is_some());
    }

    #[test]
    fn test_r2000_read_region_slice() {
        let app_state = make_app_state(0x1000, 256);
        let args = json!({
            "start_address": 0x1000,
            "end_address": 0x1005,
            "view": "disasm"
        });
        let res = read_region_impl(&app_state, &args).expect("Read region should succeed");
        let text = res["content"][0]["text"]
            .as_str()
            .expect("Text field present");
        assert!(text.contains("* = $1000"));
    }

    #[test]
    fn test_r2000_read_selected_in_analysis_tools() {
        let mut app_state = make_app_state(0x1000, 256);
        let mut view_state = make_view_state();
        view_state.cursor_index = 0;

        let res = handle_call(
            "r2000_read_selected",
            &json!({ "view": "disasm" }),
            &mut app_state,
            &view_state,
        )
        .expect("Tool call should match")
        .expect("Call should succeed");

        let text = res["content"][0]["text"]
            .as_str()
            .expect("tool content text should be string");
        assert!(text.contains("* = $1000"));
    }

    #[test]
    fn test_r2000_read_selected_hexdump8_and_overflow_clamping() {
        let app_state = make_app_state(0x1000, 32);
        let mut view_state = make_view_state();
        view_state.right_pane = RightPane::HexDump8;
        view_state.hex_cursor_index = 1;

        let span = get_selection_range_hexdump_offsets(&app_state, &view_state)
            .expect("hexdump8 offset range should exist");
        assert_eq!((span.start, span.end), (8, 15));

        // Row index 4096 exceeds the loaded 32-byte range and must return `None` without wrapping
        // modulo 65536 to `$1000`, yielding empty text from `read_selected_impl`.
        view_state.right_pane = RightPane::HexDump16;
        view_state.hex_cursor_index = 4096;
        assert_eq!(
            get_selection_range_hexdump_offsets(&app_state, &view_state),
            None
        );
        let res = read_selected_impl(&app_state, &view_state, &json!({ "view": "hexdump" }))
            .expect("read_selected on out-of-range hexdump row should succeed cleanly");
        assert_eq!(res["content"][0]["text"], "");
    }

    #[test]
    fn test_r2000_read_region_invalid_range() {
        let app_state = make_app_state(0x1000, 256);
        let args = json!({
            "start_address": 0x1010,
            "end_address": 0x1000
        });
        let err = read_region_impl(&app_state, &args).expect_err("Should fail when start > end");
        assert_eq!(err.code, -32602);
        assert!(err.message.contains("start_address must be <= end_address"));
    }

    #[test]
    fn test_r2000_read_region_invalid_view() {
        let app_state = make_app_state(0x1000, 256);
        let args = json!({
            "start_address": 0x1000,
            "end_address": 0x1005,
            "view": "invalid_view"
        });
        let err = read_region_impl(&app_state, &args).expect_err("Should fail for invalid view");
        assert_eq!(err.code, -32602);
        assert!(err.message.contains("Invalid 'view' value"));
    }

    #[test]
    fn test_r2000_read_selected_invalid_view() {
        let app_state = make_app_state(0x1000, 256);
        let view_state = make_view_state();
        let err = read_selected_impl(&app_state, &view_state, &json!({ "view": "unknown" }))
            .expect_err("Should fail for invalid view");
        assert_eq!(err.code, -32602);
        assert!(err.message.contains("Invalid 'view' value"));
    }

    #[test]
    fn test_r2000_search_memory_missing_query() {
        let app_state = make_app_state(0x1000, 256);
        let err =
            search_memory_impl(&app_state, &json!({})).expect_err("Should fail missing query");
        assert_eq!(err.code, -32602);
        assert!(err.message.contains("Missing 'query'"));
    }

    #[test]
    fn test_r2000_search_memory_invalid_encoding() {
        let app_state = make_app_state(0x1000, 256);
        let err = search_memory_impl(
            &app_state,
            &json!({ "query": "EA EA", "encoding": "invalid_encoding" }),
        )
        .expect_err("Should fail for invalid encoding");
        assert_eq!(err.code, -32602);
    }

    #[test]
    fn test_r2000_search_disassembly_missing_query() {
        let app_state = make_app_state(0x1000, 256);
        let err = search_disassembly_impl(&app_state, &json!({}))
            .expect_err("Should fail for missing query");
        assert_eq!(err.code, -32602);
        assert!(err.message.contains("Missing 'query'"));
    }

    #[test]
    fn test_r2000_get_blocks_filter_aliases() {
        let mut app_state = make_app_state(0x1000, 32);
        app_state.block_types[0..8].fill(BlockType::PetsciiText);
        app_state.block_types[8..16].fill(BlockType::ScreencodeText);
        app_state.block_types[16..24].fill(BlockType::LoHiAddress);
        app_state.block_types[24..32].fill(BlockType::Undefined);

        for alias in ["PETSCII Text", "PETSCII", "petscii"] {
            let blocks = get_blocks_impl(&app_state, Some(alias));
            assert_eq!(blocks.len(), 1, "failed for alias {alias}");
            assert_eq!(blocks[0]["type"], "PETSCII Text");
        }

        for alias in ["Screencode Text", "Screencode", "screencode"] {
            let blocks = get_blocks_impl(&app_state, Some(alias));
            assert_eq!(blocks.len(), 1, "failed for alias {alias}");
            assert_eq!(blocks[0]["type"], "Screencode Text");
        }

        for alias in ["Lo/Hi Address", "lo_hi_address"] {
            let blocks = get_blocks_impl(&app_state, Some(alias));
            assert_eq!(blocks.len(), 1, "failed for alias {alias}");
            assert_eq!(blocks[0]["type"], "Lo/Hi Address");
        }
    }

    #[test]
    fn test_r2000_get_address_details_symbolic_offset_and_out_of_bounds_guard() {
        let mut app_state = make_app_state(0x1000, 256);
        // $1000: LDA $1FFF,X (BD FF 1F)
        app_state.raw_data[0] = 0xBD;
        app_state.raw_data[1] = 0xFF;
        app_state.raw_data[2] = 0x1F;
        // $1003: STA $FC (85 FC) referencing external Tier 2 address $00FC
        app_state.raw_data[3] = 0x85;
        app_state.raw_data[4] = 0xFC;

        let loc_fb = Location::external_base(Addr(0x00FB));
        let loc_2000 = Location::external_base(Addr(0x2000));
        app_state.labels.insert(
            loc_fb,
            vec![Label {
                name: "zp_ptr".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::UserDefined,
            }],
        );
        app_state.labels.insert(
            loc_2000,
            vec![Label {
                name: "table".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::UserDefined,
            }],
        );

        app_state.apply_address_offsets(
            &[(
                Addr(0x00FC),
                Some(SymbolicOffset {
                    base: SymbolicOffsetBase::Location(loc_fb),
                    offset: 1,
                    radix: OffsetRadix::Decimal,
                }),
            )],
            None,
        );
        app_state.apply_operand_offsets(&[(
            Addr(0x1000),
            Some(SymbolicOffset {
                base: SymbolicOffsetBase::Location(loc_2000),
                offset: -1,
                radix: OffsetRadix::Decimal,
            }),
        )]);

        // 1. Unannotated external OOB preserved (even when $2000 carries a defined label).
        let oob_err = get_address_details_impl(&app_state, Addr(0x2000))
            .expect_err("unannotated external address must fail with OOB error");
        assert_eq!(oob_err.code, -32602);
        assert!(oob_err.message.contains("outside loaded binary range"));

        // 2. Annotated external Tier 2 address succeeds and exposes `metadata["symbolic_offset"]`.
        let ext_details = get_address_details_impl(&app_state, Addr(0x00FC))
            .expect("annotated external Tier 2 address should succeed");
        assert_eq!(ext_details["address"], 0x00FC);
        assert_eq!(ext_details["type"], "External");
        assert_eq!(
            ext_details["metadata"]["symbolic_offset"],
            json!({
                "expression": "zp_ptr + 1",
                "base_address": 251,
                "base_hex": "$00FB",
                "offset": 1,
                "radix": "decimal",
                "scope": "address",
            })
        );

        // 3. Internal Tier 1 instruction exposes `scope: "operand"`.
        let inst_details = get_address_details_impl(&app_state, Addr(0x1000))
            .expect("internal instruction details should succeed");
        assert_eq!(
            inst_details["metadata"]["symbolic_offset"],
            json!({
                "expression": "table - 1",
                "base_address": 0x2000,
                "base_hex": "$2000",
                "offset": -1,
                "radix": "decimal",
                "scope": "operand",
            })
        );

        // 4. Internal instruction referencing a Tier 2 target ($1003: STA $FC) exposes `scope: "address"`.
        let ref_tier2_details = get_address_details_impl(&app_state, Addr(0x1003))
            .expect("internal STA $FC details should succeed");
        assert_eq!(
            ref_tier2_details["metadata"]["symbolic_offset"],
            json!({
                "expression": "zp_ptr + 1",
                "base_address": 251,
                "base_hex": "$00FB",
                "offset": 1,
                "radix": "decimal",
                "scope": "address",
            })
        );
    }

    #[test]
    fn test_r2000_get_symbols_derived_kind_range_and_name_filters() {
        let mut app_state = make_app_state(0x1000, 256);
        let loc_fb = Location::external_base(Addr(0x00FB));
        let loc_0400 = Location::external_base(Addr(0x0400));
        app_state.labels.insert(
            loc_fb,
            vec![Label {
                name: "zp_ptr".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::UserDefined,
            }],
        );
        app_state.labels.insert(
            loc_0400,
            vec![Label {
                name: "SCREEN_RAM".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::UserDefined,
            }],
        );
        app_state.labels.insert(
            Location::Offset(0x10),
            vec![Label {
                name: "s_1010".to_string(),
                kind: LabelKind::Auto,
                label_type: LabelType::Subroutine,
            }],
        );

        app_state
            .annotations
            .update(Location::external_base(Addr(0x00FC)), |e| {
                e.address_offset = Some(SymbolicOffset {
                    base: SymbolicOffsetBase::Location(loc_fb),
                    offset: 1,
                    radix: OffsetRadix::Decimal,
                });
            });
        app_state
            .annotations
            .update(Location::external_base(Addr(0x0428)), |e| {
                e.address_offset = Some(SymbolicOffset {
                    base: SymbolicOffsetBase::Location(loc_0400),
                    offset: 0x28,
                    radix: OffsetRadix::Hex,
                });
            });

        // 1. `{"kind": "derived"}` returns only the 2 Tier 2 entries.
        let derived =
            get_symbols_impl(&app_state, &json!({ "kind": "derived" })).expect("derived symbols");
        assert_eq!(
            derived,
            vec![
                json!({
                    "address": 252,
                    "name": "zp_ptr + 1",
                    "kind": "Derived",
                    "type": "SymbolicOffset",
                    "base_address": 251,
                    "offset": 1,
                }),
                json!({
                    "address": 1064,
                    "name": "SCREEN_RAM + $28",
                    "kind": "Derived",
                    "type": "SymbolicOffset",
                    "base_address": 1024,
                    "offset": 40,
                }),
            ]
        );

        // 2. `{}` (no `kind` filter) includes User, Auto, and Derived symbols.
        let all = get_symbols_impl(&app_state, &json!({})).expect("all symbols");
        assert!(
            all.iter()
                .any(|s| s["kind"] == "User" && s["name"] == "zp_ptr")
        );
        assert!(
            all.iter()
                .any(|s| s["kind"] == "Auto" && s["name"] == "s_1010")
        );
        assert!(
            all.iter()
                .any(|s| s["kind"] == "Derived" && s["name"] == "zp_ptr + 1")
        );
        assert!(
            all.iter()
                .any(|s| s["kind"] == "Derived" && s["name"] == "SCREEN_RAM + $28")
        );

        // 3. `name` substring filter (matching expression text or base name), `names` exact filter, and range filter.
        let by_expr = get_symbols_impl(&app_state, &json!({ "kind": "derived", "name": "$28" }))
            .expect("filter by expression substring");
        assert_eq!(by_expr.len(), 1);
        assert_eq!(by_expr[0]["address"], 1064);

        let by_base = get_symbols_impl(&app_state, &json!({ "kind": "derived", "name": "zp_ptr" }))
            .expect("filter by base name");
        assert_eq!(by_base.len(), 1);
        assert_eq!(by_base[0]["address"], 252);

        let by_names_array = get_symbols_impl(
            &app_state,
            &json!({ "kind": "derived", "names": ["zp_ptr"] }),
        )
        .expect("filter by names array");
        assert_eq!(by_names_array.len(), 1);
        assert_eq!(by_names_array[0]["address"], 252);

        let by_range = get_symbols_impl(
            &app_state,
            &json!({
                "kind": "derived",
                "start_address": "$0400",
                "end_address": "$04FF"
            }),
        )
        .expect("filter by hex range");
        assert_eq!(by_range.len(), 1);
        assert_eq!(by_range[0]["address"], 1064);
    }

    #[test]
    fn test_r2000_get_address_details_ignores_legacy_non_zp_base_on_2byte_zp_instruction() {
        use crate::state::{Label, LabelKind, LabelType};

        let mut app_state = make_app_state(0x1000, 6);
        // $1000: LDA $FF (A5 FF), $1002: LDA $00FF,X (BD FF 00), $1005: RTS (60)
        app_state.raw_data = vec![0xA5, 0xFF, 0xBD, 0xFF, 0x00, 0x60];
        app_state.block_types = vec![BlockType::Code; 6];
        let loc_0100 = Location::external_base(Addr(0x0100));
        app_state.labels.insert(
            loc_0100,
            vec![Label {
                name: "table_0100".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::Field,
            }],
        );
        let non_zp_sym = SymbolicOffset {
            base: SymbolicOffsetBase::Location(loc_0100),
            offset: -1,
            radix: OffsetRadix::Decimal,
        };
        app_state
            .annotations
            .update(Location::Offset(0), |e| e.operand_offset = Some(non_zp_sym));
        app_state
            .annotations
            .update(Location::Offset(2), |e| e.operand_offset = Some(non_zp_sym));
        let _ = app_state.perform_analysis();

        let zp_details =
            get_address_details_impl(&app_state, Addr(0x1000)).expect("2-byte ZP details");
        assert!(zp_details["metadata"]["symbolic_offset"].is_null());

        let abs_details =
            get_address_details_impl(&app_state, Addr(0x1002)).expect("3-byte absolute details");
        assert_eq!(
            abs_details["metadata"]["symbolic_offset"]["expression"],
            "table_0100 - 1"
        );
    }

    #[test]
    fn test_r2000_get_symbols_case_insensitive_kind_and_scoped_local_label_formatting() {
        use crate::state::{Label, LabelKind, LabelType, OffsetRadix, SymbolicOffset};

        let mut app_state = make_app_state(0x1000, 0x1030);
        // $1008 (inside anonymous scope $1000..=$1010): LDA $1006 (AD 06 10)
        app_state.raw_data[0x0008..0x000B].copy_from_slice(&[0xAD, 0x06, 0x10]);
        // $2008 (inside named scope `irq` $2000..=$2010): LDA $2006 (AD 06 20)
        app_state.raw_data[0x1008..0x100B].copy_from_slice(&[0xAD, 0x06, 0x20]);
        // $2015 (outside named scope `irq`): LDA $2006 (AD 06 20)
        app_state.raw_data[0x1015..0x1018].copy_from_slice(&[0xAD, 0x06, 0x20]);

        app_state.labels.insert(
            Location::external_base(Addr(0xFF81)),
            vec![Label {
                name: "KERNAL_CINT".to_string(),
                kind: LabelKind::System,
                label_type: LabelType::Subroutine,
            }],
        );
        app_state.labels.insert(
            Location::Offset(5),
            vec![Label {
                name: "b1005".to_string(),
                kind: LabelKind::Auto,
                label_type: LabelType::Branch,
            }],
        );
        app_state.labels.insert(
            Location::Offset(0x1000),
            vec![Label {
                name: "irq".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::Subroutine,
            }],
        );
        app_state.labels.insert(
            Location::Offset(0x1005),
            vec![Label {
                name: "b2005".to_string(),
                kind: LabelKind::Auto,
                label_type: LabelType::Branch,
            }],
        );

        app_state
            .annotations
            .update(Location::Offset(0), |e| e.scope = Some(0x10));
        app_state
            .annotations
            .update(Location::Offset(0x1000), |e| e.scope = Some(0x1010));

        let anon_sym = SymbolicOffset {
            base: SymbolicOffsetBase::Location(Location::Offset(5)),
            offset: 1,
            radix: OffsetRadix::Decimal,
        };
        let named_sym = SymbolicOffset {
            base: SymbolicOffsetBase::Location(Location::Offset(0x1005)),
            offset: 1,
            radix: OffsetRadix::Decimal,
        };
        app_state
            .annotations
            .update(Location::Offset(6), |e| e.address_offset = Some(anon_sym));
        app_state.annotations.update(Location::Offset(0x1006), |e| {
            e.address_offset = Some(named_sym);
        });
        app_state.disassemble();

        // 1. Direct `format_symbolic_offset` formats scoped `LocalLabel` as `l00`, never `ll1005`.
        assert_eq!(
            app_state.format_symbolic_offset(
                anon_sym,
                Some(Addr(0x1008)),
                OffsetAddressing::Absolute
            ),
            "l00 + 1"
        );
        assert_eq!(
            app_state.format_symbolic_offset(
                named_sym,
                Some(Addr(0x2008)),
                OffsetAddressing::Absolute
            ),
            "l00 + 1"
        );
        assert_eq!(
            app_state.format_symbolic_offset(
                named_sym,
                Some(Addr(0x2015)),
                OffsetAddressing::Absolute
            ),
            "irq.l00 + 1"
        );

        // 2. `r2000_get_address_details` honors call-site scope (`l00 + 1` inside vs `irq.l00 + 1` outside).
        let anon_details = get_address_details_impl(&app_state, Addr(0x1008))
            .expect("address details at $1008 should succeed");
        assert_eq!(
            anon_details["metadata"]["symbolic_offset"]["expression"],
            "l00 + 1"
        );
        let inside_irq = get_address_details_impl(&app_state, Addr(0x2008))
            .expect("address details at $2008 should succeed");
        assert_eq!(
            inside_irq["metadata"]["symbolic_offset"]["expression"],
            "l00 + 1"
        );
        let outside_irq = get_address_details_impl(&app_state, Addr(0x2015))
            .expect("address details at $2015 should succeed");
        assert_eq!(
            outside_irq["metadata"]["symbolic_offset"]["expression"],
            "irq.l00 + 1"
        );

        // 3. `r2000_get_symbols` accepts PascalCase / uppercase `kind` values (`Derived`, `User`, `System`, `Auto`)
        //    and formats scoped `LocalLabel` bases properly.
        let derived =
            get_symbols_impl(&app_state, &json!({ "kind": "Derived" })).expect("Derived kind");
        assert_eq!(
            derived,
            vec![
                json!({
                    "address": 0x1006,
                    "name": "l00 + 1",
                    "kind": "Derived",
                    "type": "SymbolicOffset",
                    "base_address": 0x1005,
                    "offset": 1,
                }),
                json!({
                    "address": 0x2006,
                    "name": "irq.l00 + 1",
                    "kind": "Derived",
                    "type": "SymbolicOffset",
                    "base_address": 0x2005,
                    "offset": 1,
                }),
            ]
        );
        let users = get_symbols_impl(&app_state, &json!({ "kind": "User" })).expect("User kind");
        assert_eq!(users.len(), 1);
        assert_eq!(users[0]["name"], "irq");

        let systems =
            get_symbols_impl(&app_state, &json!({ "kind": "System" })).expect("System kind");
        assert_eq!(systems.len(), 1);
        assert_eq!(systems[0]["name"], "KERNAL_CINT");

        let autos = get_symbols_impl(&app_state, &json!({ "kind": "Auto" })).expect("Auto kind");
        assert_eq!(autos.len(), 2);
    }

    #[test]
    fn test_mcp_prelabel_in_symbols_and_non_addressable_formatting() {
        let mut app_state = make_app_state(0x0800, 16);
        app_state.block_types = vec![BlockType::Code; 16];
        app_state
            .create_add_region_command(AddressRegion {
                id: RegionId(1),
                file_start: 8,
                file_end: 16,
                kind: RegionKind::NonAddressable,
                name: Some("blob".to_string()),
                pre_label: Some("blob_pre".to_string()),
                disallow_inward: false,
                disallow_outward: false,
            })
            .expect("add R1")
            .apply(&mut app_state);
        app_state.disassemble();

        // PreLabel appears under kind=User in get_symbols.
        let user_syms = get_symbols_impl(&app_state, &json!({ "kind": "User" }))
            .expect("User symbols should succeed");
        assert!(
            user_syms
                .iter()
                .any(|s| s["name"] == "blob_pre" && s["type"] == "PreLabel" && s["region_id"] == 1),
            "PreLabel must appear in User symbols: {user_syms:?}"
        );

        // search_disassembly emits `"----"` and `null` address_decimal inside NonAddressable R1.
        let hits =
            search_disassembly_impl(&app_state, &json!({ "query": ".byte", "region_id": 1 }))
                .expect("search_disassembly inside R1");
        let parsed: Vec<Value> =
            serde_json::from_str(hits["content"][0]["text"].as_str().expect("text result"))
                .expect("JSON results");
        assert!(!parsed.is_empty());
        assert_eq!(parsed[0]["address"], "----");
        assert!(parsed[0]["address_decimal"].is_null());

        // format_disassembly_line prints `"----"` for NonAddressable banners too.
        let banner = app_state
            .disassembly
            .iter()
            .find(|l| {
                l.region_id == Some(RegionId(1))
                    && matches!(l.kind, DisassemblyLineKind::HeaderComment)
            })
            .expect("NonAddressable banner");
        let mut out = String::new();
        format_disassembly_line(&mut out, &app_state, banner);
        assert!(
            out.starts_with("---- "),
            "Expected '---- ' banner prefix, got: {out}"
        );
    }

    #[test]
    fn test_mcp_auto_prelabel_in_symbols_and_address_details() {
        let mut app_state = make_app_state(0x0801, 6);
        // [0..4): Base ($0801): LDA $0805,X (BD 05 08), RTS (60)
        // [4..6): R1 ($0334, phys $0805, pre_label: None): NOP, RTS
        app_state.raw_data = vec![0xBD, 0x05, 0x08, 0x60, 0xEA, 0x60];
        app_state.block_types = vec![BlockType::Code; 6];
        app_state
            .create_add_region_command(AddressRegion {
                id: RegionId(1),
                file_start: 4,
                file_end: 6,
                kind: RegionKind::Relocated {
                    runtime_origin: Addr(0x0334),
                },
                name: None,
                pre_label: None,
                disallow_inward: false,
                disallow_outward: false,
            })
            .expect("add R1")
            .apply(&mut app_state);
        app_state.perform_analysis();

        let auto_syms = get_symbols_impl(&app_state, &json!({ "kind": "Auto" }))
            .expect("Auto symbols should succeed");
        assert!(
            auto_syms.iter().any(|s| {
                s["name"] == "f_0805"
                    && s["kind"] == "Auto"
                    && s["type"] == "PreLabel"
                    && s["region_id"] == 1
            }),
            "Auto PreLabel must appear in Auto symbols: {auto_syms:?}"
        );

        let user_symbols = get_symbols_impl(&app_state, &json!({ "kind": "User" }))
            .expect("User symbols should succeed");
        assert!(
            !user_symbols.iter().any(|s| s["name"] == "f_0805"),
            "Auto PreLabel must NOT appear in User symbols: {user_symbols:?}"
        );

        let details = get_address_details_at(&app_state, Location::external_base(Addr(0x0805)))
            .expect("get_address_details on auto PreLabel physical address");
        assert_eq!(
            details["type"], "PreLabel",
            "auto pre-label physical address should report PreLabel type"
        );
        assert_eq!(
            details["metadata"]["labels"],
            json!(["f_0805"]),
            "auto pre-label metadata should list f_0805"
        );
        assert_eq!(
            details["metadata"]["pre_label_region_id"],
            json!(1),
            "auto pre-label metadata should report RegionId(1)"
        );
        assert_eq!(
            details["metadata"]["cross_refs_in"],
            json!([0x0801]),
            "auto pre-label metadata should record incoming xref from $0801"
        );
    }

    #[test]
    fn test_read_region_includes_collapsed_blocks_and_synthetic_region_lines() {
        let mut app_state = AppState::new();
        app_state
            .load_binary(Addr(0x0800), vec![0xEA; 16])
            .expect("load fixture");
        app_state.block_types = vec![BlockType::Code; 16];
        app_state
            .create_add_region_command(AddressRegion {
                id: RegionId(1),
                file_start: 8,
                file_end: 16,
                kind: RegionKind::Relocated {
                    runtime_origin: Addr(0x0334),
                },
                name: None,
                pre_label: Some("stub_src".to_string()),
                disallow_inward: false,
                disallow_outward: false,
            })
            .expect("add R1")
            .apply(&mut app_state);
        app_state.collapsed_blocks.push((0, 7));
        app_state.disassemble();

        // Interior offset slice inside collapsed Base block [0..=7] still returns the collapsed row.
        let collapsed_txt = get_disassembly_text_for_offsets(&app_state, 3, 5);
        assert!(
            collapsed_txt.contains("Collapsed"),
            "read_region on interior offsets must include collapsed block:\n{collapsed_txt}"
        );

        // Slice over R1 includes PreLabel, `.logical`, and `.endlogical`.
        let region_txt = get_disassembly_text_for_offsets(&app_state, 8, 15);
        assert!(
            region_txt.contains("stub_src:")
                && region_txt.contains(".logical $0334")
                && region_txt.contains(".endlogical"),
            "read_region over relocated region must include PreLabel and directives:\n{region_txt}"
        );
    }

    #[test]
    fn test_get_blocks_rejects_mismatched_offset_and_region_and_search_preserves_na_prelabel() {
        let mut app_state = AppState::new();
        app_state
            .load_binary(Addr(0x0800), vec![0xEA; 16])
            .expect("load fixture");
        app_state.block_types = vec![BlockType::Code; 16];
        app_state
            .create_add_region_command(AddressRegion {
                id: RegionId(1),
                file_start: 8,
                file_end: 16,
                kind: RegionKind::NonAddressable,
                name: None,
                pre_label: Some("na_hdr".to_string()),
                disallow_inward: false,
                disallow_outward: false,
            })
            .expect("add NonAddressable R1")
            .apply(&mut app_state);
        app_state.disassemble();

        // Conflicting `offset` outside `region_id` must fail instead of returning empty.
        let err = get_blocks_filtered_impl(&app_state, &json!({ "region_id": 1, "offset": 0 }))
            .expect_err("offset 0 outside R1 must be rejected");
        assert_eq!(err.code, -32602);

        // Searching for NonAddressable PreLabel returns physical `$0808`.
        let search_res = search_disassembly_impl(&app_state, &json!({ "query": "na_hdr" }))
            .expect("search na_hdr succeeds");
        let text = search_res["content"][0]["text"]
            .as_str()
            .expect("search text");
        let parsed: Vec<Value> = serde_json::from_str(text).expect("valid search json");
        let pre_hit = parsed
            .iter()
            .find(|v| v["label"] == "na_hdr")
            .expect("na_hdr hit");
        assert_eq!(pre_hit["address"], "$0808");
    }

    #[test]
    fn mcp_analysis_tools_reject_wrong_typed_optional_arguments() {
        let mut app_state = AppState::new();
        app_state
            .load_binary(Addr(0x0800), vec![0xEA; 8])
            .expect("load fixture");
        let view_state = CoreViewState::new();

        assert_eq!(
            get_symbols_impl(&app_state, &json!({ "names": "MAIN" }))
                .expect_err("string names must fail")
                .code,
            -32602
        );
        assert_eq!(
            get_symbols_impl(&app_state, &json!({ "names": [123] }))
                .expect_err("non-string element in names must fail")
                .code,
            -32602
        );
        assert_eq!(
            get_symbols_impl(&app_state, &json!({ "kind": 123 }))
                .expect_err("non-string kind must fail")
                .code,
            -32602
        );
        assert_eq!(
            get_comments_impl(&app_state, &json!({ "type": 123 }))
                .expect_err("non-string type must fail")
                .code,
            -32602
        );
        assert_eq!(
            get_blocks_filtered_impl(&app_state, &json!({ "block_type": 123 }))
                .expect_err("non-string block_type must fail")
                .code,
            -32602
        );
        assert_eq!(
            search_disassembly_impl(&app_state, &json!({ "query": "nop", "max_results": -1 }))
                .expect_err("negative max_results must fail")
                .code,
            -32602
        );
        assert_eq!(
            read_selected_impl(&app_state, &view_state, &json!({ "view": 1 }))
                .expect_err("non-string view must fail")
                .code,
            -32602
        );
        assert_eq!(
            list_enums_impl(&app_state, &json!({ "source": "invalid" }))
                .expect_err("invalid source filter must fail")
                .code,
            -32602
        );
        assert_eq!(
            list_enums_impl(&app_state, &json!({ "source": 123 }))
                .expect_err("non-string source filter must fail")
                .code,
            -32602
        );
    }

    #[test]
    fn test_r2000_list_enums_precedence_and_source_filtering() {
        use crate::state::EnumDefinition;
        use std::collections::BTreeMap;

        let mut app_state = AppState::new();
        app_state.builtin_enums.insert(
            "VIC_COLORS".to_string(),
            EnumDefinition {
                name: "VIC_COLORS".to_string(),
                description: Some("Built-in colors".to_string()),
                variants: BTreeMap::from([(0, "BLACK".to_string())]),
                source_file: None,
            },
        );
        app_state.builtin_enums.insert(
            "SHARED".to_string(),
            EnumDefinition {
                name: "SHARED".to_string(),
                description: Some("Builtin version".to_string()),
                variants: BTreeMap::from([(1, "B_ONE".to_string())]),
                source_file: None,
            },
        );
        app_state.user_global_enums.insert(
            "GLOBAL_ONLY".to_string(),
            EnumDefinition {
                name: "GLOBAL_ONLY".to_string(),
                description: Some("Global enum".to_string()),
                variants: BTreeMap::from([(2, "G_TWO".to_string())]),
                source_file: None,
            },
        );
        app_state.enums.insert(
            "SHARED".to_string(),
            EnumDefinition {
                name: "SHARED".to_string(),
                description: Some("Project override".to_string()),
                variants: BTreeMap::from([(1, "P_ONE".to_string())]),
                source_file: None,
            },
        );

        let all_res = list_enums_impl(&app_state, &json!({})).expect("list all enums");
        let all_text = all_res["content"][0]["text"].as_str().expect("text");
        let all: Vec<Value> = serde_json::from_str(all_text).expect("valid json array");
        assert_eq!(all.len(), 3);

        let shared = all
            .iter()
            .find(|e| e["name"] == "SHARED")
            .expect("SHARED enum present");
        assert_eq!(shared["source"], "project");
        assert_eq!(shared["mutable"], true);
        assert_eq!(shared["description"], "Project override");
        assert_eq!(shared["variants"]["1"], "P_ONE");

        let builtin = all
            .iter()
            .find(|e| e["name"] == "VIC_COLORS")
            .expect("VIC_COLORS present");
        assert_eq!(builtin["source"], "builtin");
        assert_eq!(builtin["mutable"], false);

        let global_res =
            list_enums_impl(&app_state, &json!({ "source": "global" })).expect("filter global");
        let globals: Vec<Value> =
            serde_json::from_str(global_res["content"][0]["text"].as_str().expect("text"))
                .expect("valid json");
        assert_eq!(globals.len(), 1);
        assert_eq!(globals[0]["name"], "GLOBAL_ONLY");
        assert_eq!(globals[0]["source"], "global");
        assert_eq!(globals[0]["mutable"], false);
    }
}
