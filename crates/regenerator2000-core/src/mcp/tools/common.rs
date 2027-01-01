//! Shared utility functions for Model Context Protocol (MCP) tool handlers.
//!
//! This module provides parameter parsers, error constructors, and block conversion
//! helpers for all MCP tool submodules.

use crate::commands::Command;
use crate::mcp::types::McpError;
use crate::state::types::{Addr, AddrSpan, BlockType, OffsetSpan};
use crate::state::{
    AddressRegion, AppState, Location, OffsetCandidate, RegionId, RegionKind, TargetSpace,
};
#[cfg(test)]
use crate::view_state::CoreViewState;
use serde_json::{Value, json};
use std::collections::BTreeMap;
#[cfg(test)]
use std::mem;

/// Creates an [`McpError`] with the specified JSON-RPC error `code` and `message`.
pub fn make_mcp_error(code: i32, message: impl Into<String>) -> McpError {
    McpError {
        code,
        message: message.into(),
        data: None,
    }
}

/// Parses a 16-bit [`Addr`] from a JSON [`Value`] (integer or hex/decimal string).
///
/// # Errors
///
/// Returns [`McpError`] if `val` is out of the `0..=65535` range or is not a valid address.
pub(crate) fn parse_address_value(val: &Value, key: &str) -> Result<Addr, McpError> {
    if let Some(n) = val.as_u64() {
        if let Ok(addr) = u16::try_from(n) {
            return Ok(Addr(addr));
        }
        return Err(make_mcp_error(
            -32602,
            format!("Address out of range (0-65535): {n}"),
        ));
    }

    if let Some(s) = val.as_str()
        && let Some(addr) = parse_address_string(s)
    {
        return Ok(Addr(addr));
    }

    Err(make_mcp_error(
        -32602,
        format!(
            "Invalid address format for '{key}'. Expected u16 integer or hex string (e.g. 4096 or \"$1000\"/\"0x1000\")"
        ),
    ))
}

/// Extracts and parses a required 16-bit [`Addr`] parameter from `args[key]`.
///
/// This function accepts decimal integers (for example, `4096`) and strings with
/// `0x`, `0X`, or `$` prefixes (for example, `"0x1000"` or `"$1000"`).
///
/// # Errors
///
/// Returns [`McpError`] if `key` is missing, `null`, or cannot be parsed as a 16-bit [`Addr`].
pub fn parse_address_arg(args: &Value, key: &str) -> Result<Addr, McpError> {
    let val = args
        .get(key)
        .filter(|v| !v.is_null())
        .ok_or_else(|| make_mcp_error(-32602, format!("Missing required parameter: '{key}'")))?;

    parse_address_value(val, key)
}

/// Extracts an optional string parameter from `args[key]`, rejecting non-null non-string values.
///
/// # Errors
///
/// Returns [`McpError`] (`-32602`) if `args[key]` is present and non-null but not a string.
pub(crate) fn parse_optional_str_arg<'a>(
    args: &'a Value,
    key: &str,
) -> Result<Option<&'a str>, McpError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.as_str())),
        Some(_) => Err(make_mcp_error(
            -32602,
            format!("Invalid '{key}' (expected a string)"),
        )),
    }
}

/// Extracts an optional boolean parameter from `args[key]`, rejecting non-null non-boolean values.
///
/// # Errors
///
/// Returns [`McpError`] (`-32602`) if `args[key]` is present and non-null but not a boolean.
pub(crate) fn parse_optional_bool_arg(args: &Value, key: &str) -> Result<Option<bool>, McpError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(_) => Err(make_mcp_error(
            -32602,
            format!("Invalid '{key}' (expected a boolean)"),
        )),
    }
}

/// Parses an optional JSON object mapping zero-page addresses (`"$FB"`, `"0xFB"`, `"251"`)
/// to scoped variable alias names (for example, `{"$FB": "src_ptr", "$FD": "dst_ptr"}`).
///
/// # Errors
///
/// Returns [`McpError`] (`-32602`) if `args[key]` is not a JSON object, any key is not a valid
/// zero-page address (`$00..=$FF`), or any value is not a string.
pub(crate) fn parse_optional_scope_vars_arg(
    args: &Value,
    key: &str,
) -> Result<Option<BTreeMap<Addr, String>>, McpError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Object(map)) => {
            let mut vars = BTreeMap::new();
            for (raw_addr, raw_name) in map {
                let addr_u16 = parse_address_string(raw_addr).ok_or_else(|| {
                    make_mcp_error(
                        -32602,
                        format!(
                            "Invalid zero-page address key '{raw_addr}' in '{key}' (expected $00-$FF, 0x00-0xFF, or 0-255)"
                        ),
                    )
                })?;
                if addr_u16 > 0x00FF {
                    return Err(make_mcp_error(
                        -32602,
                        format!(
                            "Scoped variable address ${addr_u16:04X} in '{key}' must be in zero page ($00-$FF)"
                        ),
                    ));
                }
                let name = raw_name.as_str().ok_or_else(|| {
                    make_mcp_error(
                        -32602,
                        format!(
                            "Invalid variable name for '{raw_addr}' in '{key}' (expected string)"
                        ),
                    )
                })?;
                let addr = Addr(addr_u16);
                if vars.insert(addr, name.to_string()).is_some() {
                    return Err(make_mcp_error(
                        -32602,
                        format!("Duplicate zero-page address ${addr_u16:02X} in '{key}'"),
                    ));
                }
            }
            Ok(Some(vars))
        }
        Some(_) => Err(make_mcp_error(
            -32602,
            format!("Invalid '{key}' (expected an object mapping zero-page addresses to names)"),
        )),
    }
}

/// Extracts an optional unsigned 64-bit integer from `args[key]`, rejecting non-null invalid values.
///
/// # Errors
///
/// Returns [`McpError`] (`-32602`) if `args[key]` is present and non-null but not a non-negative integer.
pub(crate) fn parse_optional_u64_arg(args: &Value, key: &str) -> Result<Option<u64>, McpError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_u64().map(Some).ok_or_else(|| {
            make_mcp_error(
                -32602,
                format!("Invalid '{key}' (expected a non-negative integer)"),
            )
        }),
    }
}

/// Extracts an optional string array parameter from `args[key]`, rejecting non-arrays or non-string items.
///
/// # Errors
///
/// Returns [`McpError`] (`-32602`) if `args[key]` is present and non-null but not an array of strings.
pub(crate) fn parse_optional_str_array_arg<'a>(
    args: &'a Value,
    key: &str,
) -> Result<Option<Vec<&'a str>>, McpError> {
    let Some(val) = args.get(key).filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let Some(arr) = val.as_array() else {
        return Err(make_mcp_error(
            -32602,
            format!("Invalid '{key}' (expected an array of strings)"),
        ));
    };
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(s) = item.as_str() else {
            return Err(make_mcp_error(
                -32602,
                format!("Invalid element in '{key}' (expected strings)"),
            ));
        };
        out.push(s);
    }
    Ok(Some(out))
}

/// Extracts and parses an optional 16-bit [`Addr`] parameter from `args[key]`.
///
/// Returns `Ok(None)` when `key` is absent or `null`.
///
/// # Errors
///
/// Returns [`McpError`] if `args[key]` is present and non-null but is not a valid 16-bit [`Addr`].
pub fn parse_optional_address_arg(args: &Value, key: &str) -> Result<Option<Addr>, McpError> {
    let Some(val) = args.get(key).filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    parse_address_value(val, key).map(Some)
}

/// Extracts an optional `(start_address, end_address)` pair from `args`.
///
/// Both `start_address` and `end_address` must be provided together and satisfy
/// `start_address <= end_address`.
///
/// # Errors
///
/// Returns [`McpError`] if either address is invalid, if only one endpoint is provided,
/// or if `start_address > end_address`.
pub fn parse_optional_address_range_arg(args: &Value) -> Result<Option<AddrSpan>, McpError> {
    let start_opt = parse_optional_address_arg(args, "start_address")?;
    let end_opt = parse_optional_address_arg(args, "end_address")?;

    match (start_opt, end_opt) {
        (Some(start), Some(end)) if start <= end => Ok(Some(AddrSpan { start, end })),
        (Some(_), Some(_)) => Err(make_mcp_error(
            -32602,
            "start_address must be <= end_address",
        )),
        (Some(_), None) | (None, Some(_)) => Err(make_mcp_error(
            -32602,
            "Both start_address and end_address must be provided together",
        )),
        (None, None) => Ok(None),
    }
}

/// Controls whether [`parse_optional_filter_ranges`] rejects bare address ranges spanning overlays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AmbiguityCheck {
    /// Reject bare address ranges overlapping any multi-space overlay with `-32602`.
    Enforce,
    /// Skip overlay ambiguity checks (for example, when `region_id` or `offset` is already pinned).
    Skip,
}

/// Parsed optional offset and address filter bounds returned by [`parse_optional_filter_ranges`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FilterRangeBounds {
    /// Inclusive byte-offset bounds when `start_offset`/`end_offset` are provided.
    pub offset_range: Option<OffsetSpan>,
    /// Inclusive 16-bit address bounds when `start_address`/`end_address` are provided.
    pub addr_range: Option<AddrSpan>,
}

/// Parses optional offset range (`start_offset`/`end_offset`) or address range
/// (`start_address`/`end_address`) filter bounds from `args`.
///
/// When `ambiguity_check` is [`AmbiguityCheck::Enforce`], bare address ranges overlapping any
/// multi-space overlay are rejected with `-32602`.
///
/// # Errors
///
/// Returns [`McpError`] (`-32602`) on invalid, inverted, or ambiguous filter bounds.
pub(crate) fn parse_optional_filter_ranges(
    app_state: &AppState,
    args: &Value,
    ambiguity_check: AmbiguityCheck,
) -> Result<FilterRangeBounds, McpError> {
    let has_off_range = args.get("start_offset").is_some_and(|v| !v.is_null())
        || args.get("end_offset").is_some_and(|v| !v.is_null());
    if has_off_range {
        let r = resolve_mcp_offset_range(app_state, args)?;
        return Ok(FilterRangeBounds {
            offset_range: Some(OffsetSpan {
                start: r.start_offset,
                end: r.end_offset,
            }),
            addr_range: None,
        });
    }

    let range = parse_optional_address_range_arg(args)?;
    if let Some(span) = range
        && ambiguity_check == AmbiguityCheck::Enforce
    {
        check_address_range_ambiguity(app_state, span.start, span.end)?;
    }
    Ok(FilterRangeBounds {
        offset_range: None,
        addr_range: range,
    })
}

/// Parses a string representation of a 16-bit address (decimal, `0x` hex, `0X` hex, or `$` hex).
#[must_use]
pub fn parse_address_string(s: &str) -> Option<u16> {
    let s = s.trim();
    if let Some(hex) = s
        .strip_prefix("0x")
        .or_else(|| s.strip_prefix("0X"))
        .or_else(|| s.strip_prefix('$'))
    {
        u16::from_str_radix(hex, 16).ok()
    } else {
        s.parse::<u16>().ok()
    }
}

/// Parses an optional non-negative byte offset from `args[key]`.
///
/// Accepts unsigned integers or decimal / `0x` / `$` strings. Returns `Ok(None)` if `key` is
/// absent or `null`.
///
/// # Errors
///
/// Returns [`McpError`] (`-32602`) if `args[key]` is negative, not an integer, or overflows `usize`.
pub(crate) fn parse_optional_usize_arg(args: &Value, key: &str) -> Result<Option<usize>, McpError> {
    let Some(val) = args.get(key).filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    if let Some(n) = val.as_u64() {
        return usize::try_from(n).map(Some).map_err(|_| {
            make_mcp_error(
                -32602,
                format!("Value for '{key}' overflows supported offset range: {n}"),
            )
        });
    }
    if let Some(s) = val.as_str() {
        let trimmed = s.trim();
        let parsed: Option<usize> = if let Some(hex) = trimmed
            .strip_prefix("0x")
            .or_else(|| trimmed.strip_prefix("0X"))
            .or_else(|| trimmed.strip_prefix('$'))
        {
            usize::from_str_radix(hex, 16).ok()
        } else {
            trimmed.parse().ok()
        };
        if let Some(off) = parsed {
            return Ok(Some(off));
        }
    }
    Err(make_mcp_error(
        -32602,
        format!("Invalid '{key}': expected non-negative integer byte offset"),
    ))
}

/// Parses an optional non-zero [`RegionId`] from `args[key]` (integer `>= 1` or `"R<id>"`).
///
/// Returns `Ok(None)` when `key` is absent or `null`.
///
/// # Errors
///
/// Returns [`McpError`] (`-32602`) when `args[key]` is `0`, negative, non-numeric, or overflows `u32`.
pub(crate) fn parse_optional_region_id_arg(
    args: &Value,
    key: &str,
) -> Result<Option<RegionId>, McpError> {
    let Some(val) = args.get(key).filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let parsed: Option<u32> = if let Some(n) = val.as_u64() {
        u32::try_from(n).ok()
    } else if let Some(s) = val.as_str() {
        let trimmed = s.trim();
        let digits = trimmed
            .strip_prefix('R')
            .or_else(|| trimmed.strip_prefix('r'))
            .unwrap_or(trimmed);
        digits.parse().ok()
    } else {
        None
    };

    let Some(id) = parsed.filter(|&id| id >= 1) else {
        return Err(make_mcp_error(
            -32602,
            format!("Invalid '{key}': expected positive integer region ID (>= 1)"),
        ));
    };
    Ok(Some(RegionId(id)))
}

/// Validates that `region_id` exists in `app_state.address_map` and returns a reference to it.
///
/// # Errors
///
/// Returns [`McpError`] (`-32602`) if no region with `region_id` exists.
pub(crate) fn validate_region_exists(
    app_state: &AppState,
    region_id: RegionId,
) -> Result<&AddressRegion, McpError> {
    app_state
        .address_map
        .region_by_id(region_id)
        .ok_or_else(|| make_mcp_error(-32602, format!("Address region R{} not found", region_id.0)))
}

/// Builds a structured `-32602` ambiguity error listing candidate `(region_id, offset, region_name)`
/// entries when a bare 16-bit `address` matches two or more spaces without `offset` or `region_id`.
pub(crate) fn make_ambiguous_address_error(
    app_state: &AppState,
    addr: Addr,
    candidates: &[OffsetCandidate],
) -> McpError {
    let mut desc_parts = Vec::with_capacity(candidates.len());
    let mut json_candidates = Vec::with_capacity(candidates.len());

    for &candidate in candidates {
        let (region_id, region_name): (Option<u32>, Option<&str>) = match candidate.space {
            TargetSpace::Base => (None, Some("Base Space")),
            TargetSpace::Region(rid) => {
                let name = app_state
                    .address_map
                    .region_by_id(rid)
                    .and_then(|r| r.name.as_deref());
                (Some(rid.0), name)
            }
        };
        let rid_display = region_id.map_or_else(|| "null".to_string(), |id| id.to_string());
        let name_display = region_name.unwrap_or("<unnamed>");
        let offset = candidate.offset;
        desc_parts.push(format!(
            "(region_id: {rid_display}, offset: {offset} (+${offset:04X}), region_name: \"{name_display}\")"
        ));
        json_candidates.push(json!({
            "region_id": region_id,
            "offset": offset,
            "region_name": region_name,
        }));
    }

    McpError {
        code: -32602,
        message: format!(
            "Ambiguous address ${:04X} matches {} spaces; specify 'offset' or 'region_id'. Candidates: {}",
            addr.0,
            candidates.len(),
            desc_parts.join(", ")
        ),
        data: Some(json!({
            "address": addr.0,
            "candidates": json_candidates,
        })),
    }
}

/// Builds a structured `-32602` ambiguity error when a target address matches multiple
/// [`TargetSpace`]s (e.g., when disambiguating an instruction operand target).
pub(crate) fn make_ambiguous_spaces_error(
    app_state: &AppState,
    addr: Addr,
    spaces: &[TargetSpace],
) -> McpError {
    let mut desc_parts = Vec::with_capacity(spaces.len());
    let mut json_candidates = Vec::with_capacity(spaces.len());

    for &space in spaces {
        let (region_id, region_name): (Option<u32>, Option<&str>) = match space {
            TargetSpace::Base => (None, Some("Base Space")),
            TargetSpace::Region(rid) => {
                let name = app_state
                    .address_map
                    .region_by_id(rid)
                    .and_then(|r| r.name.as_deref());
                (Some(rid.0), name)
            }
        };
        let label = match (region_id, region_name) {
            (None, _) => "Base Space".to_string(),
            (Some(id), Some(name)) => format!("R{id} ({name})"),
            (Some(id), None) => format!("R{id}"),
        };
        desc_parts.push(label);
        json_candidates.push(json!({
            "region_id": region_id,
            "region_name": region_name,
        }));
    }

    McpError {
        code: -32602,
        message: format!(
            "Ambiguous target address ${:04X} matches {} spaces ({}). Call 'r2000_set_target_region' with 'target_region' to pin the target space.",
            addr.0,
            spaces.len(),
            desc_parts.join(", ")
        ),
        data: Some(json!({
            "address": addr.0,
            "candidates": json_candidates,
        })),
    }
}

/// Validates that `off` is within `app_state.raw_data` and, when `region_id` is `Some`,
/// belongs to that region.
///
/// # Errors
///
/// Returns [`McpError`] (`-32602`) if `off` is out of bounds or belongs to a different region.
pub(crate) fn validate_offset_in_optional_region(
    app_state: &AppState,
    off: usize,
    region_id: Option<RegionId>,
) -> Result<(), McpError> {
    if off >= app_state.raw_data.len() {
        return Err(make_mcp_error(
            -32602,
            format!(
                "Byte offset {off} (+${off:04X}) is out of bounds (binary size: {})",
                app_state.raw_data.len()
            ),
        ));
    }
    if let Some(expected_rid) = region_id
        && app_state.address_map.region_at_offset(off).map(|r| r.id) != Some(expected_rid)
    {
        return Err(make_mcp_error(
            -32602,
            format!(
                "Byte offset {off} (+${off:04X}) does not belong to region R{}",
                expected_rid.0
            ),
        ));
    }
    Ok(())
}

/// Rejects an inclusive 16-bit `start..=end` address range when it overlaps any address claimed
/// by two or more spaces without `region_id` or byte-offset bounds.
///
/// # Errors
///
/// Returns [`McpError`] (`-32602`) listing candidate `(region_id, offset, region_name)` entries
/// for the first ambiguous address inside `start..=end`.
pub(crate) fn check_address_range_ambiguity(
    app_state: &AppState,
    start: Addr,
    end: Addr,
) -> Result<(), McpError> {
    let data_len = app_state.raw_data.len();
    let check_probe = |addr: Addr| -> Result<(), McpError> {
        let cands = app_state
            .address_map
            .all_offset_candidates_for_addr(addr, data_len);
        if cands.len() >= 2 {
            return Err(make_ambiguous_address_error(app_state, addr, &cands));
        }
        Ok(())
    };

    check_probe(start)?;
    check_probe(end)?;

    for region in app_state.address_map.regions() {
        let RegionKind::Relocated { runtime_origin } = region.kind else {
            continue;
        };
        let region_end_u32 = u32::from(runtime_origin.0) + (region.len() as u32).saturating_sub(1);
        let region_end = Addr(u16::try_from(region_end_u32.min(0xFFFF)).unwrap_or(u16::MAX));
        let lo = start.max(runtime_origin);
        let hi = end.min(region_end);
        if lo <= hi {
            // Probe `lo`, `hi`, `origin()`, and every Base Space resumption boundary (`r.file_end`)
            // inside `lo..=hi` so interior overlaps with Base Space or Base holes are caught in
            // O(R) without scanning every 16-bit address in `start..=end`.
            check_probe(lo)?;
            if hi != lo {
                check_probe(hi)?;
            }
            if (lo..=hi).contains(&app_state.origin()) {
                check_probe(app_state.origin())?;
            }
            for r in app_state.address_map.regions() {
                if r.file_end < data_len
                    && app_state.address_map.region_at_offset(r.file_end).is_none()
                {
                    let resume_addr = app_state.address_map.physical_addr(r.file_end);
                    if (lo..=hi).contains(&resume_addr) {
                        check_probe(resume_addr)?;
                    }
                }
            }
        }
    }

    Ok(())
}

/// Controls how [`resolve_mcp_location`] handles addresses outside loaded binary bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExternalPolicy {
    /// Allow resolving to [`Location::External`] (`Base` or `Isolated(rid)`).
    Allow,
    /// Reject addresses outside loaded binary bytes with `-32602`.
    Reject,
}

/// Selects which JSON key carries the explicit 0-based byte offset for [`resolve_mcp_location`].
///
/// Tools whose schema already uses `"offset"` for a signed byte displacement
/// (`r2000_set_symbolic_offset`, `r2000_set_immediate_format`) pass [`Self::FileOffset`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OffsetKeyName {
    /// Read `"offset"` (falling back to `"file_offset"` if absent).
    Offset,
    /// Read `"file_offset"` only (leaving `"offset"` for signed displacement).
    FileOffset,
}

/// Resolved point location returned by [`resolve_mcp_location`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ResolvedMcpLocation {
    /// Canonical [`Location`] (`Offset` or `External`).
    pub location: Location,
    /// Effective 16-bit address (`None` only inside [`RegionKind::NonAddressable`]).
    pub address: Option<Addr>,
    /// Byte offset in `raw_data` when `location` is [`Location::Offset`].
    pub offset: Option<usize>,
    /// Enclosing or isolated [`RegionId`], if any.
    pub region_id: Option<RegionId>,
}

impl ResolvedMcpLocation {
    /// Formats a human-readable identifier for MCP tool responses (`$XXXX`, `offset +$XXXX`,
    /// or `$XXXX (external)`).
    #[must_use]
    pub(crate) fn display_label(&self) -> String {
        match (self.address, self.offset, self.region_id) {
            (Some(addr), Some(_), Some(rid)) => format!("${addr:04X} (R{})", rid.0),
            (Some(addr), Some(_), None) => format!("${addr:04X}"),
            (None, Some(off), Some(rid)) => format!("offset +${off:04X} (R{})", rid.0),
            (None, Some(off), None) => format!("offset +${off:04X}"),
            (Some(addr), None, Some(rid)) => format!("${addr:04X} (external R{})", rid.0),
            (Some(addr), None, None) => format!("${addr:04X} (external)"),
            (None, None, _) => "unknown".to_string(),
        }
    }
}

/// Resolves a single MCP target from optional `offset`/`file_offset`, `region_id`, and `address`
/// parameters using [`AddressMap`](crate::state::AddressMap).
///
/// # Errors
///
/// Returns [`McpError`] (`-32602`) on missing/invalid/conflicting parameters, unknown `region_id`,
/// out-of-bounds byte offsets, disallowed external targets, or ambiguous bare addresses matching
/// two or more overlays.
pub(crate) fn resolve_mcp_location(
    app_state: &AppState,
    args: &Value,
    offset_key: OffsetKeyName,
    external_policy: ExternalPolicy,
) -> Result<ResolvedMcpLocation, McpError> {
    let offset_opt = match offset_key {
        OffsetKeyName::Offset => match parse_optional_usize_arg(args, "offset")? {
            Some(off) => Some(off),
            None => parse_optional_usize_arg(args, "file_offset")?,
        },
        OffsetKeyName::FileOffset => parse_optional_usize_arg(args, "file_offset")?,
    };
    let region_id_opt = parse_optional_region_id_arg(args, "region_id")?;
    let addr_opt = parse_optional_address_arg(args, "address")?;

    if let Some(rid) = region_id_opt {
        let _ = validate_region_exists(app_state, rid)?;
    }

    if let Some(off) = offset_opt {
        validate_offset_in_optional_region(app_state, off, region_id_opt)?;
        let actual_region = app_state.address_map.region_at_offset(off).map(|r| r.id);
        let eff_addr = app_state.address_map.offset_to_addr(off);
        if let Some(expected_addr) = addr_opt
            && eff_addr != Some(expected_addr)
        {
            let actual_desc =
                eff_addr.map_or_else(|| "non-addressable".to_string(), |a| format!("${a:04X}"));
            return Err(make_mcp_error(
                -32602,
                format!(
                    "Byte offset {off} (+${off:04X}) maps to {actual_desc}, conflicting with 'address' ${expected_addr:04X}"
                ),
            ));
        }
        return Ok(ResolvedMcpLocation {
            location: Location::Offset(off),
            address: eff_addr,
            offset: Some(off),
            region_id: actual_region,
        });
    }

    let Some(addr) = addr_opt else {
        return Err(make_mcp_error(
            -32602,
            match offset_key {
                OffsetKeyName::Offset => "Missing required parameter: 'address' (or 'offset')",
                OffsetKeyName::FileOffset => {
                    "Missing required parameter: 'address' (or 'file_offset')"
                }
            },
        ));
    };

    if let Some(rid) = region_id_opt {
        let region = validate_region_exists(app_state, rid)?;
        if let Some(off) = region.addr_to_offset(addr) {
            return Ok(ResolvedMcpLocation {
                location: Location::Offset(off),
                address: Some(addr),
                offset: Some(off),
                region_id: Some(rid),
            });
        }
        if external_policy == ExternalPolicy::Allow && region.disallow_outward {
            return Ok(ResolvedMcpLocation {
                location: Location::external_isolated(addr, rid),
                address: Some(addr),
                offset: None,
                region_id: Some(rid),
            });
        }
        return Err(make_mcp_error(
            -32602,
            format!("Address ${addr:04X} is outside region R{}", rid.0),
        ));
    }

    let candidates = app_state
        .address_map
        .all_offset_candidates_for_addr(addr, app_state.raw_data.len());
    match candidates.as_slice() {
        [] => match external_policy {
            ExternalPolicy::Allow => Ok(ResolvedMcpLocation {
                location: Location::external_base(addr),
                address: Some(addr),
                offset: None,
                region_id: None,
            }),
            ExternalPolicy::Reject => Err(make_mcp_error(
                -32602,
                format!("Address ${addr:04X} is outside loaded binary range"),
            )),
        },
        &[candidate] => {
            let rid = match candidate.space {
                TargetSpace::Base => None,
                TargetSpace::Region(r) => Some(r),
            };
            Ok(ResolvedMcpLocation {
                location: Location::Offset(candidate.offset),
                address: Some(addr),
                offset: Some(candidate.offset),
                region_id: rid,
            })
        }
        _ => Err(make_ambiguous_address_error(app_state, addr, &candidates)),
    }
}

/// Resolved inclusive byte-offset span returned by [`resolve_mcp_offset_range`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ResolvedMcpOffsetRange {
    /// Inclusive start byte offset in `raw_data`.
    pub start_offset: usize,
    /// Inclusive end byte offset in `raw_data`.
    pub end_offset: usize,
    /// Effective 16-bit address at `start_offset` (`None` if `NonAddressable`).
    pub start_addr: Option<Addr>,
    /// Effective 16-bit address at `end_offset` (`None` if `NonAddressable`).
    pub end_addr: Option<Addr>,
    /// Shared [`RegionId`] if the range stays inside a single region.
    pub region_id: Option<RegionId>,
}

/// Resolves an inclusive byte-offset range from either `start_offset`/`end_offset` or
/// `start_address`/`end_address` (with optional `region_id` disambiguation).
///
/// # Errors
///
/// Returns [`McpError`] (`-32602`) on missing/incomplete/inverted bounds, out-of-range offsets or
/// addresses, unknown `region_id`, or ambiguous bare addresses matching two or more overlays.
pub(crate) fn resolve_mcp_offset_range(
    app_state: &AppState,
    args: &Value,
) -> Result<ResolvedMcpOffsetRange, McpError> {
    let start_off_opt = parse_optional_usize_arg(args, "start_offset")?;
    let end_off_opt = parse_optional_usize_arg(args, "end_offset")?;
    let region_id_opt = parse_optional_region_id_arg(args, "region_id")?;

    if let Some(rid) = region_id_opt {
        let _ = validate_region_exists(app_state, rid)?;
    }

    if start_off_opt.is_some() || end_off_opt.is_some() {
        let (Some(start_offset), Some(end_offset)) = (start_off_opt, end_off_opt) else {
            return Err(make_mcp_error(
                -32602,
                "Both start_offset and end_offset must be provided together",
            ));
        };
        if start_offset > end_offset {
            return Err(make_mcp_error(
                -32602,
                format!("start_offset ({start_offset}) must be <= end_offset ({end_offset})"),
            ));
        }
        if end_offset >= app_state.raw_data.len() {
            return Err(make_mcp_error(
                -32602,
                format!(
                    "Offset range {start_offset}..={end_offset} exceeds binary length {}",
                    app_state.raw_data.len()
                ),
            ));
        }
        if let Some(rid) = region_id_opt {
            let region = validate_region_exists(app_state, rid)?;
            if !region.contains_offset(start_offset) || !region.contains_offset(end_offset) {
                return Err(make_mcp_error(
                    -32602,
                    format!(
                        "Offset range {start_offset}..={end_offset} is outside region R{}",
                        rid.0
                    ),
                ));
            }
        }
        let start_addr = app_state.address_map.offset_to_addr(start_offset);
        let end_addr = app_state.address_map.offset_to_addr(end_offset);
        if let Some(expected_start) = parse_optional_address_arg(args, "start_address")?
            && start_addr != Some(expected_start)
        {
            return Err(make_mcp_error(
                -32602,
                format!(
                    "start_offset {start_offset} conflicts with start_address ${expected_start:04X}"
                ),
            ));
        }
        if let Some(expected_end) = parse_optional_address_arg(args, "end_address")?
            && end_addr != Some(expected_end)
        {
            return Err(make_mcp_error(
                -32602,
                format!("end_offset {end_offset} conflicts with end_address ${expected_end:04X}"),
            ));
        }
        let region_id = match (
            app_state.address_map.region_at_offset(start_offset),
            app_state.address_map.region_at_offset(end_offset),
        ) {
            (Some(a), Some(b)) if a.id == b.id => Some(a.id),
            _ => None,
        };
        return Ok(ResolvedMcpOffsetRange {
            start_offset,
            end_offset,
            start_addr,
            end_addr,
            region_id,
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

    let resolve_endpoint = |addr: Addr| -> Result<usize, McpError> {
        if let Some(rid) = region_id_opt {
            let region = validate_region_exists(app_state, rid)?;
            return region.addr_to_offset(addr).ok_or_else(|| {
                make_mcp_error(
                    -32602,
                    format!("Address ${addr:04X} is outside region R{}", rid.0),
                )
            });
        }
        let candidates = app_state
            .address_map
            .all_offset_candidates_for_addr(addr, app_state.raw_data.len());
        match candidates.as_slice() {
            [] => Err(make_mcp_error(
                -32602,
                format!("Address ${addr:04X} is outside loaded binary range"),
            )),
            &[candidate] => Ok(candidate.offset),
            _ => Err(make_ambiguous_address_error(app_state, addr, &candidates)),
        }
    };

    if region_id_opt.is_none() {
        check_address_range_ambiguity(app_state, start_addr, end_addr)?;
    }
    let start_offset = resolve_endpoint(start_addr)?;
    let end_offset = resolve_endpoint(end_addr)?;
    if start_offset > end_offset {
        return Err(make_mcp_error(
            -32602,
            format!("Resolved offset range {start_offset}..={end_offset} is inverted"),
        ));
    }
    if region_id_opt.is_none()
        && end_offset
            >= app_state
                .address_map
                .span_end_at(start_offset, app_state.raw_data.len())
    {
        return Err(make_mcp_error(
            -32602,
            "Address range crosses an address region boundary; use 'start_offset'/'end_offset' or stay within a single region",
        ));
    }

    let region_id = match (
        app_state.address_map.region_at_offset(start_offset),
        app_state.address_map.region_at_offset(end_offset),
    ) {
        (Some(a), Some(b)) if a.id == b.id => Some(a.id),
        _ => None,
    };

    Ok(ResolvedMcpOffsetRange {
        start_offset,
        end_offset,
        start_addr: Some(start_addr),
        end_addr: Some(end_addr),
        region_id,
    })
}

/// Converts a memory region to `target_type`, records the undo snapshot, and updates disassembly.
///
/// # Errors
///
/// Returns [`McpError`] if address parsing fails, if `start_address > end_address`,
/// if the range falls outside the loaded binary bounds, or if a 2-byte split word/address
/// block type has an odd byte length.
pub fn convert_region(
    app_state: &mut AppState,
    args: &Value,
    target_type: BlockType,
) -> Result<Value, McpError> {
    let resolved = resolve_mcp_offset_range(app_state, args)?;
    let range = resolved.start_offset..resolved.end_offset + 1;

    if matches!(
        target_type,
        BlockType::LoHiAddress | BlockType::HiLoAddress | BlockType::LoHiWord | BlockType::HiLoWord
    ) && !range.len().is_multiple_of(2)
    {
        return Err(make_mcp_error(
            -32602,
            "Address/Word block requires even number of bytes",
        ));
    }

    let old_types = app_state
        .block_types
        .get(range.clone())
        .ok_or_else(|| make_mcp_error(-32602, "Offset range out of bounds"))?
        .to_vec();
    let command = Command::SetBlockType {
        range,
        new_type: target_type,
        old_types,
    };

    app_state.apply_block_command_with_analysis(command);

    let span_desc = match (resolved.start_addr, resolved.end_addr) {
        (Some(start), Some(end)) => match resolved.region_id {
            Some(rid) => format!(
                "{start}-{end} (R{}, +${:04X}..+${:04X})",
                rid.0, resolved.start_offset, resolved.end_offset
            ),
            None => format!("{start}-{end}"),
        },
        _ => format!(
            "+${:04X}..+${:04X}",
            resolved.start_offset, resolved.end_offset
        ),
    };

    Ok(serde_json::json!({
        "content": [{
            "type": "text",
            "text": format!("Region {span_desc} converted to {target_type:?}")
        }]
    }))
}

/// Creates a mock [`AppState`] with the specified `origin` address and byte `size` for unit tests.
#[cfg(test)]
#[must_use]
pub fn make_app_state(origin: u16, size: usize) -> AppState {
    let mut state = AppState::new();
    state.set_origin(Addr(origin));
    state.raw_data = vec![0u8; size];
    state.block_types = vec![BlockType::Code; size];
    state.disassemble();
    state
}

/// Creates a default [`CoreViewState`](crate::view_state::CoreViewState) for unit tests.
#[cfg(test)]
#[must_use]
pub fn make_view_state() -> CoreViewState {
    CoreViewState::new()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{Label, LabelKind, LabelType};

    #[test]
    fn test_parse_required_param_success() {
        let args = serde_json::json!({
            "address": 4096,
            "name": "main_loop"
        });
        let addr = parse_address_arg(&args, "address").expect("Should parse address");
        assert_eq!(addr, Addr(4096));
    }

    #[test]
    fn test_parse_required_param_missing() {
        let args = serde_json::json!({
            "other_param": 123
        });
        let err =
            parse_address_arg(&args, "address").expect_err("Should return error for missing param");
        assert_eq!(err.code, -32602);
        assert!(err.message.contains("Missing required parameter"));
    }

    #[test]
    fn test_parse_address_hex_and_decimal() {
        assert_eq!(parse_address_string("4096"), Some(4096));
        assert_eq!(parse_address_string("$1000"), Some(0x1000));
        assert_eq!(parse_address_string("0x1000"), Some(0x1000));
        assert_eq!(parse_address_string("0X1000"), Some(0x1000));
        assert_eq!(parse_address_string("invalid"), None);
    }

    #[test]
    fn test_parse_optional_address_range_arg_supports_hex_and_rejects_invalid() {
        let args = serde_json::json!({
            "start_address": "$1000",
            "end_address": "0x1010"
        });
        assert_eq!(
            parse_optional_address_range_arg(&args)
                .expect("valid optional address range should parse"),
            Some(AddrSpan {
                start: Addr(0x1000),
                end: Addr(0x1010)
            })
        );

        let bad_hex = serde_json::json!({
            "start_address": "$ZZZZ",
            "end_address": "$1010"
        });
        assert!(parse_optional_address_range_arg(&bad_hex).is_err());

        let out_of_range = serde_json::json!({
            "start_address": 70000,
            "end_address": 70010
        });
        assert!(parse_optional_address_range_arg(&out_of_range).is_err());
    }

    #[test]
    fn test_convert_region_rejects_odd_length_split_word_and_preserves_auto_labels_on_undo() {
        let mut app_state = make_app_state(0x1000, 16);
        let loc_1005 = Location::Offset(5);
        app_state.labels.insert(
            loc_1005,
            vec![Label {
                name: "a1005".to_string(),
                label_type: LabelType::AbsoluteAddress,
                kind: LabelKind::Auto,
            }],
        );

        let odd_err = convert_region(
            &mut app_state,
            &serde_json::json!({ "start_address": 0x1000, "end_address": 0x1002 }),
            BlockType::LoHiAddress,
        )
        .expect_err("odd byte length must fail for LoHiAddress");
        assert!(odd_err.message.contains("even number of bytes"));

        convert_region(
            &mut app_state,
            &serde_json::json!({ "start_address": 0x1000, "end_address": 0x1003 }),
            BlockType::DataByte,
        )
        .expect("DataByte conversion should succeed");
        assert!(!app_state.labels.contains_key(&loc_1005));

        let mut stack = mem::take(&mut app_state.undo_stack);
        stack.undo(&mut app_state);
        app_state.undo_stack = stack;

        assert!(
            app_state.labels.contains_key(&loc_1005),
            "undoing convert_region must restore pre-command auto labels"
        );
    }

    #[test]
    fn test_check_address_range_ambiguity_catches_base_hole_interior_overlap() {
        use crate::state::AddressMap;

        let mut app_state = make_app_state(0x0800, 0x50);
        // Layout:
        //   [0x00..0x10) Base ($0800..=$080F)
        //   [0x10..0x20) R1 (Relocated $0300..=$030F) -> Base hole at $0810..=$081F
        //   [0x20..0x25) Base ($0820..=$0824)
        //   [0x25..0x30) R3 (NonAddressable)          -> Base hole at $0825..=$082F
        //   [0x30..0x4A) R2 (Relocated $0810..=$0829) -> starts in R1 hole ($0810), overlaps
        //                                                Base ($0820..=$0824), ends in R3 hole ($0829)
        app_state.address_map = AddressMap::try_new(
            Addr(0x0800),
            vec![
                AddressRegion {
                    id: RegionId(1),
                    file_start: 0x10,
                    file_end: 0x20,
                    kind: RegionKind::Relocated {
                        runtime_origin: Addr(0x0300),
                    },
                    name: Some("r1".to_string()),
                    pre_label: None,
                    disallow_inward: false,
                    disallow_outward: false,
                },
                AddressRegion {
                    id: RegionId(3),
                    file_start: 0x25,
                    file_end: 0x30,
                    kind: RegionKind::NonAddressable,
                    name: Some("r3_na".to_string()),
                    pre_label: None,
                    disallow_inward: false,
                    disallow_outward: false,
                },
                AddressRegion {
                    id: RegionId(2),
                    file_start: 0x30,
                    file_end: 0x4A,
                    kind: RegionKind::Relocated {
                        runtime_origin: Addr(0x0810),
                    },
                    name: Some("r2".to_string()),
                    pre_label: None,
                    disallow_inward: false,
                    disallow_outward: false,
                },
            ],
            app_state.raw_data.len(),
        )
        .expect("valid address map");

        // Query $0805..=$082C:
        // - start ($0805) is Base-only
        // - end ($082C) is unmapped (R3 hole)
        // - R2 lo ($0810) is R2-only (R1 hole)
        // - R2 hi ($0829) is R2-only (R3 hole)
        // Only the Base resumption boundary at R1.file_end ($0820) inside lo..=hi exposes the overlap!
        let err = check_address_range_ambiguity(&app_state, Addr(0x0805), Addr(0x082C))
            .expect_err("interior Base resumption inside Relocated span must fail with -32602");
        assert_eq!(err.code, -32602);
        assert!(
            err.message.contains("$0820"),
            "expected ambiguity error at $0820, got: {}",
            err.message
        );

        // Query wholly inside R1's Base hole ($0810..=$081F) belongs solely to R2 and must succeed.
        check_address_range_ambiguity(&app_state, Addr(0x0810), Addr(0x081F))
            .expect("disjoint R2 span inside R1 Base hole must not be ambiguous");
    }
}
