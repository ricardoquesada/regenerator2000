//! Disassembly search engine, filter configuration, and 2D sub-cursor match resolution.
//!
//! This module implements plain-text substring matching, case-insensitive regular expression
//! matching, wildcard hex-byte pattern scanning, and PETSCII/Screencode string matching across
//! [`AppState::disassembly`](crate::state::AppState::disassembly) and collapsed memory blocks.
//!
//! [`line_matches`] computes visual sub-line indices via
//! [`DisassemblyLine::visual_line_counts`](crate::disassembler::DisassemblyLine::visual_line_counts).
//! This keeps TUI search highlights aligned with [`LabelPlacement::OwnLine`](crate::disassembler::LabelPlacement::OwnLine)
//! label rows and main opcode rows across all four assemblers.

use crate::disassembler::context::DisassemblyContext;
use crate::disassembler::{Disassembler, DisassemblyLine, DisassemblyLineKind};
use crate::state::{Addr, AppState, RegionId};
#[cfg(test)]
use crate::state::{AddressRegion, BlockType, Label, LabelKind, LabelType, RegionKind};
use crate::utils::{PetsciiCharset, petscii_to_unicode, screencode_to_petscii};
use regex::Regex;
use std::ops::Range;

// ---------------------------------------------------------------------------
// SearchFilters
// ---------------------------------------------------------------------------

/// Domain flags that control which disassembly columns and byte representations to search.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchFilters {
    /// Match against primary labels and mid-instruction relative labels.
    pub labels: bool,
    /// Match against full-line comments and trailing side comments.
    pub comments: bool,
    /// Match against instruction mnemonics and formatted operands.
    pub instructions: bool,
    /// Match against raw instruction bytes and wildcard hex byte patterns (plain-text mode only).
    pub hex_bytes: bool,
    /// Match against raw binary bytes decoded as PETSCII and Screencode text (plain-text mode only).
    pub text: bool,
    /// Compile the search query as a regular expression and disable raw byte scanning.
    pub use_regex: bool,
}

impl Default for SearchFilters {
    fn default() -> Self {
        Self {
            labels: true,
            comments: true,
            instructions: true,
            hex_bytes: true,
            text: true,
            use_regex: false,
        }
    }
}

impl SearchFilters {
    /// Returns the six filter flags as a fixed-size boolean array for UI checkbox iteration.
    #[must_use]
    pub fn as_array(&self) -> [bool; 6] {
        [
            self.labels,
            self.comments,
            self.instructions,
            self.hex_bytes,
            self.text,
            self.use_regex,
        ]
    }

    /// Toggles the filter flag at `index` (`0..6`).
    pub fn toggle(&mut self, index: usize) {
        match index {
            0 => self.labels = !self.labels,
            1 => self.comments = !self.comments,
            2 => self.instructions = !self.instructions,
            3 => self.hex_bytes = !self.hex_bytes,
            4 => self.text = !self.text,
            5 => self.use_regex = !self.use_regex,
            _ => {}
        }
    }

    /// Enables all five content category filters (`labels`, `comments`, `instructions`, `hex_bytes`, `text`).
    pub fn set_all(&mut self) {
        self.labels = true;
        self.comments = true;
        self.instructions = true;
        self.hex_bytes = true;
        self.text = true;
    }

    /// Disables all five content category filters (`labels`, `comments`, `instructions`, `hex_bytes`, `text`).
    pub fn set_none(&mut self) {
        self.labels = false;
        self.comments = false;
        self.instructions = false;
        self.hex_bytes = false;
        self.text = false;
    }
}

// ---------------------------------------------------------------------------
// SearchResult
// ---------------------------------------------------------------------------

/// A single disassembly line that matched a search query.
///
/// [`search_disassembly`] returns this struct so callers can display context
/// without a follow-up read request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchResult {
    /// Address of the matching disassembly line.
    pub address: Addr,
    /// Binary file byte offset of the matching line, if backed by storage.
    pub file_offset: Option<usize>,
    /// Region owning the matching line or isolated external equate, if any.
    pub region_id: Option<RegionId>,
    /// Label at this address, if any.
    pub label: Option<String>,
    /// Mnemonic text (e.g. `"LDA"`).
    pub mnemonic: String,
    /// Operand text (e.g. `"$D020"`).
    pub operand: String,
    /// Side comment text, if any.
    pub comment: String,
    /// Semantic kind of the matched disassembly row.
    pub kind: DisassemblyLineKind,
}
// ---------------------------------------------------------------------------
// Hex pattern helpers
// ---------------------------------------------------------------------------

/// Parses a hex byte pattern string (`"A9 00"`, `"A900"`, or `"A9 ?? D0"`) into optional bytes.
///
/// Each `"??"` pair becomes `None` (wildcard byte). Returns `None` if `query` is empty, has an
/// odd number of hex digits, or contains non-hex characters.
#[must_use]
pub fn parse_hex_pattern(query: &str) -> Option<Vec<Option<u8>>> {
    let mut pattern = Vec::new();

    // Safety check: ensure only contains hex chars, spaces, and '?'
    let allowed_chars = "0123456789abcdefABCDEF? ";
    if query.chars().any(|c| !allowed_chars.contains(c)) {
        return None;
    }

    // Remove spaces to handle both "A9 00" and "A900"
    let clean: String = query.chars().filter(|c| !c.is_whitespace()).collect();

    if clean.is_empty() {
        return None;
    }

    // Hex pattern must be pairs of characters (bytes)
    if !clean.len().is_multiple_of(2) {
        return None;
    }

    let chars: Vec<char> = clean.chars().collect();
    for chunk in chars.chunks(2) {
        let s: String = chunk.iter().collect();
        if s == "??" {
            pattern.push(None);
        } else {
            match u8::from_str_radix(&s, 16) {
                Ok(b) => pattern.push(Some(b)),
                Err(_) => return None,
            }
        }
    }
    Some(pattern)
}

/// Compiles a case-insensitive regular expression from `query`.
///
/// Prefixes `query` with `(?i)` for case-insensitive matching. Callers can prefix `query` with
/// `(?-i)` to enforce case-sensitive matching.
///
/// # Errors
/// Returns a [`regex::Error`] if `query` is not a valid regular expression.
pub fn compile_regex(query: &str) -> Result<Regex, regex::Error> {
    let pattern = format!("(?i){query}");
    Regex::new(&pattern)
}

/// Returns `true` if `pattern` matches `app_state.raw_data` starting at file byte `start_offset`.
#[must_use]
pub fn check_hex_pattern_at_offset(
    start_offset: usize,
    pattern: &[Option<u8>],
    app_state: &AppState,
) -> bool {
    let raw_len = app_state.raw_data.len();
    if raw_len == 0 || start_offset >= raw_len || start_offset + pattern.len() > raw_len {
        return false;
    }

    for (i, &byte_pat) in pattern.iter().enumerate() {
        let idx = start_offset + i;
        if let Some(target) = byte_pat
            && (idx >= raw_len || app_state.raw_data[idx] != target)
        {
            return false;
        }
    }

    true
}

/// Returns `true` if `pattern` matches `app_state.raw_data` starting at `address`.
#[must_use]
pub fn check_hex_pattern(address: Addr, pattern: &[Option<u8>], app_state: &AppState) -> bool {
    let raw_len = app_state.raw_data.len();
    if raw_len == 0 {
        return false;
    }

    let start_offset = address.offset_from(app_state.origin());
    check_hex_pattern_at_offset(start_offset, pattern, app_state)
}

// ---------------------------------------------------------------------------
// String pattern helpers (PETSCII / Screencode)
// ---------------------------------------------------------------------------

/// Checks if `query` matches the raw bytes at file byte `start_offset` in PETSCII or Screencode encoding.
#[must_use]
pub fn check_string_pattern_at_offset(
    start_offset: usize,
    query: &str,
    app_state: &AppState,
    filters: &SearchFilters,
) -> bool {
    let raw_len = app_state.raw_data.len();
    if raw_len == 0 || query.is_empty() || !filters.text {
        return false;
    }

    if start_offset >= raw_len {
        return false;
    }

    let query_chars: Vec<char> = query.chars().collect();
    let query_len = query_chars.len();

    if start_offset + query_len > raw_len {
        return false;
    }

    // Check PETSCII encoding (both shifted and unshifted).
    // `petscii_to_unicode` maps non-printable control codes to '.', so require `byte == b'.'`
    // when `query_char == '.'`.
    let petscii_match = [PetsciiCharset::Unshifted, PetsciiCharset::Shifted]
        .into_iter()
        .any(|charset| {
            query_chars.iter().enumerate().all(|(i, &query_char)| {
                let idx = start_offset + i;
                let byte = app_state.raw_data[idx];
                if query_char == '.' && byte != b'.' {
                    return false;
                }
                let petscii_char = petscii_to_unicode(byte, charset);
                petscii_char.eq_ignore_ascii_case(&query_char)
            })
        });

    if petscii_match {
        return true;
    }

    // Check Screencode encoding (convert to PETSCII first, then to Unicode).
    [PetsciiCharset::Unshifted, PetsciiCharset::Shifted]
        .into_iter()
        .any(|charset| {
            query_chars.iter().enumerate().all(|(i, &query_char)| {
                let idx = start_offset + i;
                let screencode_byte = app_state.raw_data[idx];
                let petscii_byte = screencode_to_petscii(screencode_byte);
                if query_char == '.' && petscii_byte != b'.' {
                    return false;
                }
                let sc_char = petscii_to_unicode(petscii_byte, charset);
                sc_char.eq_ignore_ascii_case(&query_char)
            })
        })
}

/// Checks if `query` matches the raw bytes at `address` in PETSCII or Screencode encoding.
#[must_use]
pub fn check_string_pattern(
    address: Addr,
    query: &str,
    app_state: &AppState,
    filters: &SearchFilters,
) -> bool {
    let raw_len = app_state.raw_data.len();
    if raw_len == 0 || query.is_empty() {
        return false;
    }

    let start_offset = address.offset_from(app_state.origin());
    check_string_pattern_at_offset(start_offset, query, app_state, filters)
}

// ---------------------------------------------------------------------------
// Instruction / disassembly-line matching
// ---------------------------------------------------------------------------

/// Tests whether `haystack` contains a match for the query.
///
/// In plain mode (`regex` is `None`), performs a case-insensitive substring search with
/// `query_lower`. In regex mode (`regex` is `Some`), matches `re` against `haystack`.
#[must_use]
fn text_matches(haystack: &str, query_lower: &str, regex: Option<&Regex>) -> bool {
    match regex {
        Some(re) => re.is_match(haystack),
        None => haystack.to_lowercase().contains(query_lower),
    }
}

/// Returns `true` when the disassembly line's non-label textual content matches the query.
///
/// Checks hex-byte alignment (in plain-text mode), mnemonic, operand, and side comment.
/// Excludes [`DisassemblyLine::label`](crate::disassembler::DisassemblyLine::label) so
/// standalone `OwnLine` labels do not also match the opcode row.
#[must_use]
fn match_instruction_content_without_label(
    line: &DisassemblyLine,
    query_lower: &str,
    regex: Option<&Regex>,
    filters: &SearchFilters,
) -> bool {
    // Hex-byte scan is plain-text only; skip when using regex.
    if filters.hex_bytes && regex.is_none() {
        use std::fmt::Write;
        let mut bytes_hex = String::with_capacity(line.bytes.len() * 2);
        for b in &line.bytes {
            let _ = write!(bytes_hex, "{b:02x}");
        }
        if bytes_hex
            .match_indices(query_lower)
            .any(|(idx, _)| idx % 2 == 0)
        {
            return true;
        }

        let bytes_hex_spaces = line
            .bytes
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<Vec<_>>()
            .join(" ");
        if bytes_hex_spaces.contains(query_lower) {
            return true;
        }
    }

    if filters.instructions && text_matches(&line.mnemonic, query_lower, regex) {
        return true;
    }

    if filters.instructions && text_matches(&line.operand, query_lower, regex) {
        return true;
    }

    if filters.comments && text_matches(&line.comment, query_lower, regex) {
        return true;
    }

    false
}

/// Returns `true` when the disassembly line's textual content matches the query.
///
/// Hex-byte matching uses byte-aligned scanning in plain-text mode only. Mnemonic, operand,
/// comment, and label fields use text or regex matching.
#[must_use]
pub fn match_instruction_content(
    line: &DisassemblyLine,
    query_lower: &str,
    regex: Option<&Regex>,
    filters: &SearchFilters,
) -> bool {
    if match_instruction_content_without_label(line, query_lower, regex, filters) {
        return true;
    }

    if filters.labels
        && let Some(lbl) = &line.label
        && text_matches(lbl, query_lower, regex)
    {
        return true;
    }

    false
}

/// Returns the list of visual sub-line indices within `line` that match the query.
///
/// Sub-indices follow [`VisualLineCounts`](crate::disassembler::VisualLineCounts) top-to-bottom order:
///
/// 1. `0..counts.labels`: Resolved mid-instruction relative labels (`* + offset`).
/// 2. `counts.labels..counts.labels + counts.comments`: Full-line `line_comment` rows.
/// 3. [`VisualLineCounts::own_line_label_sub_index()`](crate::disassembler::VisualLineCounts::own_line_label_sub_index):
///    Standalone own-line label row when [`LabelPlacement::OwnLine`](crate::disassembler::LabelPlacement::OwnLine) holds.
/// 4. [`VisualLineCounts::opcode_sub_index()`](crate::disassembler::VisualLineCounts::opcode_sub_index):
///    The main instruction, directive, equate, or scope row.
///
/// # Arguments
///
/// * `query_lower` – Lowercased query string for plain-text substring search.
/// * `hex_pattern` – Pre-parsed hex byte pattern (`None` in regex mode).
/// * `regex`       – Compiled case-insensitive regex (`None` in plain-text mode).
#[must_use]
pub fn line_matches(
    line: &DisassemblyLine,
    app_state: &AppState,
    query_lower: &str,
    hex_pattern: Option<&[Option<u8>]>,
    regex: Option<&Regex>,
    filters: &SearchFilters,
) -> Vec<usize> {
    let mut matches = Vec::new();
    let formatter = Disassembler::formatter(app_state.settings.assembler);
    let counts = line.visual_line_counts(app_state, formatter);

    // 1. Mid-instruction relative labels (`0..counts.labels`):
    // Match against both the raw resolved symbol name and the assembler-formatted relative
    // definition (for example, `_loop =*+$01` or `.label loop = * + 1`).
    for (sub_idx, mid) in line
        .mid_instruction_labels(app_state)
        .into_iter()
        .enumerate()
    {
        if filters.labels
            && (text_matches(&mid.name, query_lower, regex)
                || text_matches(&mid.format_definition(formatter), query_lower, regex))
        {
            matches.push(sub_idx);
        }
    }

    // 2. Full-line comments (`counts.labels..counts.labels + counts.comments`):
    // Skip external equate rows to match `visual_line_counts` and `render_line_comment_sub_rows`.
    if let Some(lc) = &line.line_comment
        && line.external_label_address.is_none()
    {
        for (comment_idx, comment_line) in lc.lines().enumerate() {
            if filters.comments && text_matches(comment_line, query_lower, regex) {
                matches.push(counts.labels + comment_idx);
            }
        }
    }

    let check_raw_byte_or_string_patterns = || {
        for offset in 0..line.bytes.len() {
            if let Some(line_off) = line.file_offset {
                let byte_off = line_off + offset;
                if let Some(pattern) = hex_pattern
                    && check_hex_pattern_at_offset(byte_off, pattern, app_state)
                {
                    return true;
                }
                if check_string_pattern_at_offset(byte_off, query_lower, app_state, filters) {
                    return true;
                }
            } else {
                let addr = line.address.wrapping_add(offset as u16);
                if let Some(pattern) = hex_pattern
                    && check_hex_pattern(addr, pattern, app_state)
                {
                    return true;
                }
                if check_string_pattern(addr, query_lower, app_state, filters) {
                    return true;
                }
            }
        }
        false
    };

    // 3 & 4. Standalone `OwnLine` label row (`L + C`) vs. Main Opcode Row (`L + C + 1` or `L + C`):
    // When `LabelPlacement::OwnLine` holds, the label occupies its own visual sub-row (`own_label_sub`)
    // above the opcode row (`counts.opcode_sub_index()`). Evaluate the label on `own_label_sub` and
    // use `match_instruction_content_without_label` on `opcode_sub_index()` so a label match highlights
    // only the standalone label row while an operand/mnemonic/comment match highlights the opcode row.
    if let Some(own_label_sub) = counts.own_line_label_sub_index() {
        if filters.labels
            && (line
                .label
                .as_ref()
                .is_some_and(|lbl| text_matches(lbl, query_lower, regex))
                || line
                    .formatted_label(formatter)
                    .is_some_and(|fl| text_matches(&fl, query_lower, regex)))
        {
            matches.push(own_label_sub);
        }

        let mut inst_matched =
            match_instruction_content_without_label(line, query_lower, regex, filters);
        if !inst_matched && regex.is_none() {
            inst_matched = check_raw_byte_or_string_patterns();
        }
        if inst_matched {
            matches.push(counts.opcode_sub_index());
        }
    } else {
        let mut inst_matched = match_instruction_content(line, query_lower, regex, filters)
            || (filters.labels
                && line
                    .formatted_label(formatter)
                    .is_some_and(|fl| text_matches(&fl, query_lower, regex)));
        if !inst_matched && regex.is_none() {
            inst_matched = check_raw_byte_or_string_patterns();
        }
        if inst_matched {
            matches.push(counts.opcode_sub_index());
        }
    }

    matches
}

/// Searches the expanded content of a collapsed block for a match.
///
/// Returns `true` as soon as any line in the block matches.
#[must_use]
pub fn search_collapsed_content(
    app_state: &AppState,
    start: usize,
    end: usize,
    query_lower: &str,
    hex_pattern: Option<&[Option<u8>]>,
    regex: Option<&Regex>,
    filters: &SearchFilters,
) -> bool {
    if start >= app_state.raw_data.len()
        || end >= app_state.raw_data.len()
        || start > end
        || end >= app_state.block_types.len()
    {
        return false;
    }

    let other_collapsed: Vec<(usize, usize)> = app_state
        .collapsed_blocks
        .iter()
        .copied()
        .filter(|&b| b != (start, end))
        .collect();
    let ctx = DisassemblyContext {
        data: &app_state.raw_data,
        block_types: &app_state.block_types,
        labels: &app_state.labels,
        address_map: &app_state.address_map,
        settings: &app_state.settings,
        annotations: &app_state.annotations,
        cross_refs: &app_state.cross_refs,
        pre_label_xrefs: &app_state.pre_label_xrefs,
        collapsed_blocks: &other_collapsed,
        splitters: &app_state.splitters,
        scope_ends: app_state.annotations.scope_ends_set(),
        enums: &app_state.enums,
        user_global_enums: &app_state.user_global_enums,
        builtin_enums: &app_state.builtin_enums,
    };
    let expanded_lines = app_state
        .disassembler
        .disassemble_range_ctx(&ctx, start, end + 1);

    for line in expanded_lines {
        if line
            .file_offset
            .is_some_and(|off| (start..=end).contains(&off))
            && !line_matches(&line, app_state, query_lower, hex_pattern, regex, filters).is_empty()
        {
            return true;
        }
    }
    false
}

// ---------------------------------------------------------------------------
// Raw-memory byte scan (used by MCP r2000_search_memory)
// ---------------------------------------------------------------------------

/// Searches raw binary data for a hex or text pattern, optionally restricted to `offset_range`.
///
/// Returns up to `max_results` matching 0-based byte offsets in ascending order.
///
/// # Errors
/// Returns an error if `encoding` is unknown or if `"hex"` mode receives an invalid hex pattern.
pub fn search_memory_offsets(
    app_state: &AppState,
    query: &str,
    encoding: Option<&str>,
    offset_range: Option<Range<usize>>,
    max_results: usize,
) -> Result<Vec<usize>, String> {
    if query.trim().is_empty() || max_results == 0 || app_state.raw_data.is_empty() {
        return Ok(Vec::new());
    }

    fn strip_hex_prefix(s: &str) -> &str {
        s.trim_start_matches("0x")
            .trim_start_matches("0X")
            .trim_start_matches('$')
    }

    // Determine mode
    let mode = if let Some(enc) = encoding {
        enc
    } else if query.contains(' ')
        && query.split_whitespace().all(|s| {
            let clean = strip_hex_prefix(s);
            clean == "??" || u8::from_str_radix(clean, 16).is_ok()
        })
    {
        "hex"
    } else {
        "text"
    };

    let data_len = app_state.raw_data.len();
    let (range_start, range_end) = match offset_range {
        Some(r) => (r.start.min(data_len), r.end.min(data_len)),
        None => (0, data_len),
    };
    if range_start >= range_end {
        return Ok(Vec::new());
    }
    let span_len = range_end - range_start;
    let mut matches = Vec::new();

    match mode {
        "hex" => {
            let normalized: String = query
                .split_whitespace()
                .map(strip_hex_prefix)
                .collect::<Vec<_>>()
                .join(" ");
            let pattern = parse_hex_pattern(&normalized)
                .ok_or_else(|| format!("Invalid hex pattern: {query}"))?;
            if pattern.len() > span_len {
                return Ok(Vec::new());
            }
            for i in range_start..=range_end - pattern.len() {
                if check_hex_pattern_at_offset(i, &pattern, app_state) {
                    matches.push(i);
                    if matches.len() >= max_results {
                        break;
                    }
                }
            }
        }
        "text" => {
            let filters = SearchFilters::default();
            let query_len = query.chars().count();
            if query_len == 0 || query_len > span_len {
                return Ok(Vec::new());
            }
            for i in range_start..=range_end - query_len {
                if check_string_pattern_at_offset(i, query, app_state, &filters) {
                    matches.push(i);
                    if matches.len() >= max_results {
                        break;
                    }
                }
            }
        }
        _ => {
            return Err(format!("Unknown encoding: {mode}"));
        }
    }

    Ok(matches)
}

// ---------------------------------------------------------------------------
// search_disassembly
// ---------------------------------------------------------------------------

/// Searches disassembly lines (optionally restricted to `region_filter`) for `query` and returns
/// up to `max_results` structured matches.
///
/// When `filters.use_regex` is `true`, compiles `query` as a case-insensitive regular expression
/// via [`compile_regex`]. When `filters.use_regex` is `false`, matches `query` as a case-insensitive
/// substring across the enabled [`SearchFilters`] fields.
///
/// # Errors
/// Returns a `String` error if `filters.use_regex` is `true` and `query` is not a valid regular expression.
#[must_use = "search results should be inspected or returned to the caller"]
pub fn search_disassembly(
    app_state: &AppState,
    query: &str,
    filters: &SearchFilters,
    region_filter: Option<RegionId>,
    max_results: usize,
) -> Result<Vec<SearchResult>, String> {
    let regex = if filters.use_regex {
        match compile_regex(query) {
            Ok(re) => Some(re),
            Err(e) => return Err(format!("Invalid regex: {e}")),
        }
    } else {
        None
    };

    let hex_pattern = (!filters.use_regex && filters.hex_bytes)
        .then(|| parse_hex_pattern(query))
        .flatten();
    let query_lower = query.to_lowercase();
    let mut results = Vec::new();

    for line in &app_state.disassembly {
        if results.len() >= max_results {
            break;
        }
        if region_filter.is_some_and(|rid| line.region_id != Some(rid)) {
            continue;
        }
        let matches = line_matches(
            line,
            app_state,
            &query_lower,
            hex_pattern.as_deref(),
            regex.as_ref(),
            filters,
        );
        if !matches.is_empty() {
            results.push(SearchResult {
                address: line.address,
                file_offset: line.file_offset,
                region_id: line.region_id,
                label: line.label.clone(),
                mnemonic: line.mnemonic.clone(),
                operand: line.operand.clone(),
                comment: line.comment.clone(),
                kind: line.kind,
            });
        }
    }

    Ok(results)
}

// ===========================================================================
// Tests
// ===========================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disassembler::{DisassemblyLine, DisassemblyLineKind};
    use crate::state::Location;

    #[test]
    fn test_match_instruction_content_bytes_alignment() {
        let line = DisassemblyLine {
            address: Addr(0x1000),
            bytes: vec![0x8D, 0x02, 0x08], // 8d0208
            mnemonic: "STA".to_string(),
            operand: "$0802".to_string(),
            comment: String::new(),
            line_comment: None,
            label: None,
            opcode: None,
            show_bytes: true,
            target_address: None,
            external_label_address: None,
            is_collapsed: false,
            kind: DisassemblyLineKind::Instruction,
            file_offset: Some(0),
            region_id: None,
        };

        // "d020" is in "8d0208" starting at index 1 -> Should FAIL
        assert!(!match_instruction_content(
            &line,
            "d020",
            None,
            &SearchFilters::default()
        ));

        // "8d02" is in "8d0208" starting at index 0 -> Should PASS
        assert!(match_instruction_content(
            &line,
            "8d02",
            None,
            &SearchFilters::default()
        ));
    }

    #[test]
    fn test_get_line_matches_sub_indices() {
        let mut app_state = AppState::new();
        app_state.set_origin(Addr(0x1000));
        app_state.raw_data = vec![0xA9, 0x00];
        // Mid-address label at 0x1001
        app_state.labels.insert(
            Location::Offset(1),
            vec![Label {
                name: "mid_label".to_string(),
                label_type: LabelType::AbsoluteAddress,
                kind: LabelKind::User,
            }],
        );

        let line = DisassemblyLine {
            address: Addr(0x1000),
            bytes: vec![0xA9, 0x00], // LDA #$00
            mnemonic: "LDA".to_string(),
            operand: "#$00".to_string(),
            comment: "side comment".to_string(),
            line_comment: Some("line 1\nline 2\nline 3".to_string()),
            label: None,
            opcode: None,
            show_bytes: true,
            target_address: None,
            external_label_address: None,
            is_collapsed: false,
            kind: DisassemblyLineKind::Instruction,
            file_offset: Some(0),
            region_id: None,
        };

        // Sub-indices mapping:
        // 0: label at 0x1001
        // 1: line comment "line 1"
        // 2: line comment "line 2"
        // 3: line comment "line 3"
        // 4: Instruction (LDA #$00 ; side comment)

        // Test label match
        let filters = SearchFilters::default();
        let matches = line_matches(&line, &app_state, "mid_label", None, None, &filters);
        assert_eq!(matches, vec![0]);

        // Test line comment matches
        assert_eq!(
            line_matches(&line, &app_state, "line 1", None, None, &filters),
            vec![1]
        );
        assert_eq!(
            line_matches(&line, &app_state, "line 2", None, None, &filters),
            vec![2]
        );
        assert_eq!(
            line_matches(&line, &app_state, "line 3", None, None, &filters),
            vec![3]
        );

        // Test instruction matches
        assert_eq!(
            line_matches(&line, &app_state, "lda", None, None, &filters),
            vec![4]
        );
        assert_eq!(
            line_matches(&line, &app_state, "side", None, None, &filters),
            vec![4]
        );

        // Test multiple matches (e.g. "line" matches all comment lines)
        assert_eq!(
            line_matches(&line, &app_state, "line", None, None, &filters),
            vec![1, 2, 3]
        );
    }

    #[test]
    fn test_get_line_matches_own_line_label_vs_opcode_sub_index_no_duplicates() {
        use crate::state::{Addr, Assembler, Label, LabelKind, LabelType};

        let mut app_state = AppState::new();
        app_state.set_origin(Addr(0x1000));
        app_state.raw_data = vec![0xA9, 0x00];
        app_state.settings.assembler = Assembler::Ca65;
        app_state.labels.insert(
            Location::Offset(1),
            vec![Label {
                name: "mid_lbl".to_string(),
                label_type: LabelType::UserDefined,
                kind: LabelKind::User,
            }],
        );

        let mut line = DisassemblyLine {
            address: Addr(0x1000),
            bytes: vec![0xA9, 0x00],
            mnemonic: "LDA".to_string(),
            operand: "#$00".to_string(),
            comment: "load zero".to_string(),
            line_comment: Some("header 1\nheader 2".to_string()),
            label: Some("nineteen_char_label".to_string()),
            opcode: None,
            show_bytes: true,
            target_address: None,
            external_label_address: None,
            is_collapsed: false,
            kind: DisassemblyLineKind::Instruction,
            file_offset: Some(0),
            region_id: None,
        };

        // Visual layout in Ca65:
        // 0: mid-instruction label ("mid_lbl =*+$01")
        // 1: "header 1"
        // 2: "header 2"
        // 3: standalone OwnLine label ("nineteen_char_label:")
        // 4: main opcode row ($1000  A9 00  LDA #$00  ; load zero)
        let filters = SearchFilters::default();

        assert_eq!(
            line_matches(&line, &app_state, "mid_lbl", None, None, &filters),
            vec![0]
        );
        assert_eq!(
            line_matches(&line, &app_state, "=*+$01", None, None, &filters),
            vec![0]
        );
        assert_eq!(
            line_matches(&line, &app_state, "header 2", None, None, &filters),
            vec![2]
        );

        // Standalone OwnLine label match must ONLY return sub-index 3, never [3, 4]
        assert_eq!(
            line_matches(
                &line,
                &app_state,
                "nineteen_char_label",
                None,
                None,
                &filters
            ),
            vec![3]
        );
        assert_eq!(
            line_matches(
                &line,
                &app_state,
                "nineteen_char_label:",
                None,
                None,
                &filters
            ),
            vec![3]
        );

        // Instruction, operand, side comment, and hex bytes must point to opcode_sub_index() == 4
        assert_eq!(
            line_matches(&line, &app_state, "lda", None, None, &filters),
            vec![4]
        );
        assert_eq!(
            line_matches(&line, &app_state, "#$00", None, None, &filters),
            vec![4]
        );
        assert_eq!(
            line_matches(&line, &app_state, "load zero", None, None, &filters),
            vec![4]
        );
        assert_eq!(
            line_matches(&line, &app_state, "a900", None, None, &filters),
            vec![4]
        );

        // When side comment also contains the label substring, both rows [3, 4] match
        line.comment = "nineteen_char_label_ref".to_string();
        assert_eq!(
            line_matches(
                &line,
                &app_state,
                "nineteen_char_label",
                None,
                None,
                &filters
            ),
            vec![3, 4]
        );
    }

    #[test]
    fn test_get_line_matches_mid_instruction_label_priority_single_sub_index() {
        use crate::state::{Addr, Label, LabelKind, LabelType};

        let mut app_state = AppState::new();
        app_state.set_origin(Addr(0x1000));
        app_state.raw_data = vec![0xA9, 0x00];
        app_state.labels.insert(
            Location::Offset(1),
            vec![
                Label {
                    name: "a1001".to_string(),
                    label_type: LabelType::AbsoluteAddress,
                    kind: LabelKind::Auto,
                },
                Label {
                    name: "custom_mid".to_string(),
                    label_type: LabelType::UserDefined,
                    kind: LabelKind::User,
                },
            ],
        );

        let line = DisassemblyLine {
            address: Addr(0x1000),
            bytes: vec![0xA9, 0x00],
            mnemonic: "LDA".to_string(),
            operand: "#$00".to_string(),
            comment: String::new(),
            line_comment: None,
            label: None,
            opcode: None,
            show_bytes: true,
            target_address: None,
            external_label_address: None,
            is_collapsed: false,
            kind: DisassemblyLineKind::Instruction,
            file_offset: Some(0),
            region_id: None,
        };

        let filters = SearchFilters::default();
        assert_eq!(
            line_matches(&line, &app_state, "custom_mid", None, None, &filters),
            vec![0]
        );
        assert_eq!(
            line_matches(&line, &app_state, "lda", None, None, &filters),
            vec![1]
        );
    }
}

#[cfg(test)]
mod tests_regex {
    use super::*;
    use crate::disassembler::{DisassemblyLine, DisassemblyLineKind};

    fn make_line(
        mnemonic: &str,
        operand: &str,
        comment: &str,
        label: Option<&str>,
    ) -> DisassemblyLine {
        DisassemblyLine {
            address: Addr(0x1000),
            bytes: vec![0xEA],
            mnemonic: mnemonic.to_string(),
            operand: operand.to_string(),
            comment: comment.to_string(),
            line_comment: None,
            label: label.map(str::to_string),
            opcode: None,
            show_bytes: true,
            target_address: None,
            external_label_address: None,
            is_collapsed: false,
            kind: DisassemblyLineKind::Instruction,
            file_offset: Some(0),
            region_id: None,
        }
    }

    #[test]
    fn test_compile_regex_valid() {
        let re = compile_regex("lda.*sta").expect("valid regex should compile");
        assert!(re.is_match("LDA #$00 ; STA"));
    }

    #[test]
    fn test_compile_regex_invalid() {
        assert!(compile_regex("[invalid").is_err());
    }

    #[test]
    fn test_compile_regex_case_insensitive() {
        let re = compile_regex("LDA").expect("valid regex should compile");
        assert!(re.is_match("lda"));
        assert!(re.is_match("LDA"));
        assert!(re.is_match("Lda"));
    }

    #[test]
    fn test_regex_matches_mnemonic() {
        let line = make_line("LDA", "#$00", "", None);
        let re = compile_regex("ld.").expect("valid regex should compile");
        let filters = SearchFilters::default();
        assert!(match_instruction_content(&line, "", Some(&re), &filters));
    }

    #[test]
    fn test_regex_matches_comment() {
        let line = make_line("NOP", "", "TODO: fix this", None);
        let re = compile_regex("(TODO|FIXME)").expect("valid regex should compile");
        let filters = SearchFilters::default();
        assert!(match_instruction_content(&line, "", Some(&re), &filters));
    }

    #[test]
    fn test_regex_matches_label() {
        let line = make_line("RTS", "", "", Some("s_init_sprites"));
        let re = compile_regex("s_.*init").expect("valid regex should compile");
        let filters = SearchFilters::default();
        assert!(match_instruction_content(&line, "", Some(&re), &filters));
    }

    #[test]
    fn test_regex_does_not_match_hex_bytes() {
        // bytes = [0xA9] -> hex string "a9"; pattern matches "a" followed by any char
        // But hex scanning is disabled in regex mode, so this should NOT match
        // via hex bytes — only via mnemonic/operand/comment/label.
        let line = make_line("LDA", "#$09", "", None); // mnemonic won't match "a."
        let re = compile_regex("^a.$").expect("valid regex should compile"); // matches "a9" if hex scan were active
        let filters = SearchFilters {
            instructions: false,
            comments: false,
            labels: false,
            ..Default::default()
        };
        assert!(!match_instruction_content(&line, "", Some(&re), &filters));
    }

    #[test]
    fn test_regex_no_match() {
        let line = make_line("STA", "$D020", "", None);
        let re = compile_regex("^lda$").expect("valid regex should compile");
        let filters = SearchFilters::default();
        assert!(!match_instruction_content(&line, "", Some(&re), &filters));
    }
}

#[cfg(test)]
mod tests_hex {
    use super::*;

    #[test]
    fn test_parse_hex_pattern() {
        // Valid patterns
        assert_eq!(
            parse_hex_pattern("A9 00"),
            Some(vec![Some(0xA9), Some(0x00)])
        );
        assert_eq!(
            parse_hex_pattern("A9 00 ?? D0"),
            Some(vec![Some(0xA9), Some(0x00), None, Some(0xD0)])
        );
        assert_eq!(
            parse_hex_pattern("a900??d0"),
            Some(vec![Some(0xA9), Some(0x00), None, Some(0xD0)])
        );
        assert_eq!(parse_hex_pattern("??"), Some(vec![None]));

        // Invalid patterns
        assert_eq!(parse_hex_pattern("A"), None); // odd length
        assert_eq!(parse_hex_pattern("A9 0"), None); // odd length
        assert_eq!(parse_hex_pattern("G0"), None); // invalid char
        assert_eq!(parse_hex_pattern("LDA"), None); // invalid chars
        assert_eq!(parse_hex_pattern(""), None); // empty
        assert_eq!(parse_hex_pattern("A?"), None); // invalid wildcard (must be ??)
    }
}

#[cfg(test)]
mod tests_string {
    use super::*;
    use crate::state::{AppState, Location};

    #[test]
    fn test_check_string_pattern() {
        let mut app_state = AppState::new();
        app_state.raw_data = vec![
            0x48, 0x45, 0x4C, 0x4C, 0x4F, // "HELLO" in PETSCII (unshifted)
            0x08, 0x05, 0x0C, 0x0C, 0x0F, // "hello" in Screencodes (Shifted/Lowercase)
        ];
        app_state.set_origin(Addr(0x1000));

        // 1. PETSCII match (unshifted)
        let filters = SearchFilters::default();
        assert!(check_string_pattern(
            Addr(0x1000),
            "HELLO",
            &app_state,
            &filters
        ));
        assert!(check_string_pattern(
            Addr(0x1000),
            "hello",
            &app_state,
            &filters
        )); // Case-insensitive
        assert!(check_string_pattern(
            Addr(0x1000),
            "HellO",
            &app_state,
            &filters
        ));

        // 2. Screencode match
        // Note: screencode_to_petscii(0x08) -> 0x48 ('H' or 'h' shifted)
        assert!(check_string_pattern(
            Addr(0x1005),
            "hello",
            &app_state,
            &filters
        ));
        assert!(check_string_pattern(
            Addr(0x1005),
            "HELLO",
            &app_state,
            &filters
        ));

        // 3. No match
        assert!(!check_string_pattern(
            Addr(0x1000),
            "WORLD",
            &app_state,
            &filters
        ));
        assert!(!check_string_pattern(
            Addr(0x1008),
            "HELLO",
            &app_state,
            &filters
        )); // Out of bounds/Too long
    }

    #[test]
    fn test_string_search_at_offset() {
        use crate::disassembler::{DisassemblyLine, DisassemblyLineKind};

        let mut app_state = AppState::new();
        // Screencode for "LANDING": 0C 01 0E 04 09 0E 07
        // Let's put a dummy byte at the start to force an offset
        app_state.raw_data = vec![0x00, 0x0C, 0x01, 0x0E, 0x04, 0x09, 0x0E, 0x07];
        app_state.set_origin(Addr(0x1000));

        let line = DisassemblyLine {
            address: Addr(0x1000),
            bytes: app_state.raw_data.clone(),
            mnemonic: String::new(),
            operand: String::new(),
            comment: String::new(),
            line_comment: None,
            label: None,
            opcode: None,
            show_bytes: true,
            target_address: None,
            external_label_address: None,
            is_collapsed: false,
            kind: DisassemblyLineKind::Instruction,
            file_offset: Some(0),
            region_id: None,
        };

        // This is what line_matches CURRENTLY does (simplified)
        let query = "landing";
        let filters = SearchFilters::default();
        let found_at_start = check_string_pattern(line.address, query, &app_state, &filters);
        assert!(
            !found_at_start,
            "Should not find at start due to leading 0x00"
        );

        // The bug is that we don't check offsets. This test will help me verify the fix.
        let mut found_at_any_offset = false;
        for offset in 0..line.bytes.len() {
            if check_string_pattern(
                line.address.wrapping_add(offset as u16),
                query,
                &app_state,
                &filters,
            ) {
                found_at_any_offset = true;
                break;
            }
        }
        assert!(found_at_any_offset, "Should find 'landing' at offset 1");
    }

    #[test]
    fn test_check_string_pattern_dot_does_not_match_control_bytes() {
        let mut app_state = AppState::new();
        app_state.raw_data = vec![0x00, 0x0D, 0x80, b'.'];
        app_state.set_origin(Addr(0x1000));
        let filters = SearchFilters::default();

        assert!(!check_string_pattern(
            Addr(0x1000),
            ".",
            &app_state,
            &filters,
        ));
        assert!(!check_string_pattern(
            Addr(0x1001),
            ".",
            &app_state,
            &filters,
        ));
        assert!(!check_string_pattern(
            Addr(0x1002),
            ".",
            &app_state,
            &filters,
        ));
        assert!(check_string_pattern(
            Addr(0x1003),
            ".",
            &app_state,
            &filters,
        ));
    }

    #[test]
    fn test_search_memory_offsets_hex_and_text() {
        let mut app_state = AppState::new();
        // $1000: A9 00 8D 20 D0
        // $1005: 48 45 4C 4C 4F ("HELLO" PETSCII)
        // $100A: 08 05 0C 0C 0F ("hello" Screencode)
        app_state.raw_data = vec![
            0xA9, 0x00, 0x8D, 0x20, 0xD0, 0x48, 0x45, 0x4C, 0x4C, 0x4F, 0x08, 0x05, 0x0C, 0x0C,
            0x0F,
        ];
        app_state.set_origin(Addr(0x1000));

        // Hex search (spaced, prefixed, unspaced, wildcard)
        assert_eq!(
            search_memory_offsets(&app_state, "A9 00", Some("hex"), None, 10)
                .expect("valid hex search should succeed"),
            vec![0]
        );
        assert_eq!(
            search_memory_offsets(&app_state, "0x8D $20", Some("hex"), None, 10)
                .expect("valid hex search should succeed"),
            vec![2]
        );
        assert_eq!(
            search_memory_offsets(&app_state, "8D20D0", Some("hex"), None, 10)
                .expect("valid unspaced hex search should succeed"),
            vec![2]
        );
        assert_eq!(
            search_memory_offsets(&app_state, "A9 ?? 8D", Some("hex"), None, 10)
                .expect("valid wildcard hex search should succeed"),
            vec![0]
        );

        // Invalid hex returns Err
        assert!(search_memory_offsets(&app_state, "A9 ZZ", Some("hex"), None, 10).is_err());

        // Text search matches both PETSCII and Screencode case-insensitively
        let text_hits = search_memory_offsets(&app_state, "hello", Some("text"), None, 10)
            .expect("valid text search should succeed");
        assert_eq!(text_hits, vec![5, 10]);

        // Unknown encoding returns Err
        assert!(search_memory_offsets(&app_state, "hello", Some("octal"), None, 10).is_err());
    }

    #[test]
    fn test_search_collapsed_content_and_search_disassembly() {
        let mut app_state = AppState::new();
        // $1000: LDA #$00 (A9 00)
        // $1002: STA $D020 (8D 20 D0)
        // $1005: RTS (60)
        app_state.raw_data = vec![0xA9, 0x00, 0x8D, 0x20, 0xD0, 0x60];
        app_state.set_origin(Addr(0x1000));
        app_state.block_types = vec![BlockType::Code; 6];
        app_state.annotations.update(Location::Offset(2), |e| {
            e.user_side_comment = Some("border_color_write".to_string());
        });
        app_state.disassemble();

        // Plain-text disassembly search
        let default_filters = SearchFilters::default();
        let hits = search_disassembly(&app_state, "border_color_write", &default_filters, None, 10)
            .expect("label search should succeed");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].address, Addr(0x1002));

        // Regex disassembly search
        let regex_filters = SearchFilters {
            use_regex: true,
            ..SearchFilters::default()
        };
        let regex_hits = search_disassembly(&app_state, r"^\$d020$", &regex_filters, None, 10)
            .expect("regex operand search should succeed");
        assert_eq!(regex_hits.len(), 1);
        assert_eq!(regex_hits[0].address, Addr(0x1002));

        // Invalid regex returns Err
        assert!(search_disassembly(&app_state, "[unclosed", &regex_filters, None, 10).is_err());

        // Collapse bytes 0..=4 ($1000..=$1004) and verify search_collapsed_content finds the inner comment
        app_state.collapsed_blocks.push((0, 4));
        app_state.disassemble();
        assert!(search_collapsed_content(
            &app_state,
            0,
            4,
            "border_color_write",
            None,
            None,
            &default_filters,
        ));
        assert!(!search_collapsed_content(
            &app_state,
            0,
            4,
            "nonexistent_token",
            None,
            None,
            &default_filters,
        ));
    }

    #[test]
    fn test_search_inside_relocated_and_non_addressable_regions() {
        let mut app_state = AppState::new();
        app_state.set_origin(Addr(0x0800));
        // 0x00..0x0F: Base Space ($0800..$080E)
        // 0x10..0x17: R1 Relocated ($0334) containing DE AD BE EF + NOPs
        // 0x18..0x1F: R2 Relocated ($0334) containing PETSCII "TEST" + NOPs
        // 0x20..0x27: NonAddressable containing CA FE BA BE
        let mut raw = vec![0xEA; 0x28];
        raw[0x10..0x14].copy_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF]);
        raw[0x18..0x1C].copy_from_slice(b"TEST");
        raw[0x20..0x24].copy_from_slice(&[0xCA, 0xFE, 0xBA, 0xBE]);
        app_state.raw_data = raw;
        app_state.block_types = vec![BlockType::DataByte; 0x28];
        app_state.block_types[0x18..0x1C].fill(BlockType::PetsciiText);

        let r1 = AddressRegion {
            id: RegionId(1),
            file_start: 0x10,
            file_end: 0x18,
            kind: RegionKind::Relocated {
                runtime_origin: Addr(0x0334),
            },
            name: Some("r1".to_string()),
            pre_label: None,
            disallow_inward: false,
            disallow_outward: false,
        };
        let r2 = AddressRegion {
            id: RegionId(2),
            file_start: 0x18,
            file_end: 0x20,
            kind: RegionKind::Relocated {
                runtime_origin: Addr(0x0334),
            },
            name: Some("r2".to_string()),
            pre_label: None,
            disallow_inward: false,
            disallow_outward: false,
        };
        let na = AddressRegion {
            id: RegionId(3),
            file_start: 0x20,
            file_end: 0x28,
            kind: RegionKind::NonAddressable,
            name: Some("na".to_string()),
            pre_label: None,
            disallow_inward: false,
            disallow_outward: false,
        };
        let add_r1 = app_state
            .create_add_region_command(r1)
            .expect("R1 validates");
        add_r1.apply(&mut app_state);
        let add_r2 = app_state
            .create_add_region_command(r2)
            .expect("R2 validates");
        add_r2.apply(&mut app_state);
        let add_na = app_state
            .create_add_region_command(na)
            .expect("NA validates");
        add_na.apply(&mut app_state);
        app_state.annotations.update(Location::Offset(0x10), |e| {
            e.user_side_comment = Some("reloc_marker".to_string());
        });
        app_state.disassemble();

        let hex_r1 = parse_hex_pattern("DE AD BE EF").expect("valid hex pattern");
        let hex_na = parse_hex_pattern("CA FE BA BE").expect("valid hex pattern");
        assert!(check_hex_pattern_at_offset(0x10, &hex_r1, &app_state));
        assert!(check_hex_pattern_at_offset(0x20, &hex_na, &app_state));

        let filters = SearchFilters::default();
        assert!(check_string_pattern_at_offset(
            0x18, "TEST", &app_state, &filters
        ));

        let hex_hits: Vec<usize> = app_state
            .disassembly
            .iter()
            .filter(|line| {
                !line_matches(line, &app_state, "deadbeef", Some(&hex_r1), None, &filters)
                    .is_empty()
            })
            .filter_map(|line| line.file_offset)
            .collect();
        assert_eq!(hex_hits, vec![0x10]);

        let na_hits: Vec<usize> = app_state
            .disassembly
            .iter()
            .filter(|line| {
                !line_matches(line, &app_state, "cafebabe", Some(&hex_na), None, &filters)
                    .is_empty()
            })
            .filter_map(|line| line.file_offset)
            .collect();
        assert_eq!(na_hits, vec![0x20]);

        let text_results = search_disassembly(&app_state, "TEST", &filters, None, 10)
            .expect("text search succeeds");
        assert_eq!(text_results.len(), 1);
        assert_eq!(text_results[0].file_offset, Some(0x18));
        assert_eq!(text_results[0].region_id, Some(RegionId(2)));

        // Collapse R1 (0x10..=0x17) and verify search_collapsed_content finds comment & hex inside R1
        app_state.collapsed_blocks.push((0x10, 0x17));
        app_state.disassemble();
        assert!(search_collapsed_content(
            &app_state,
            0x10,
            0x17,
            "reloc_marker",
            None,
            None,
            &filters,
        ));
        assert!(search_collapsed_content(
            &app_state,
            0x10,
            0x17,
            "de ad be ef",
            Some(&hex_r1),
            None,
            &filters,
        ));
    }

    #[test]
    fn test_search_disassembly_matches_hex_wildcards() {
        let mut app_state = AppState::new();
        // $0800: LDA #$42 (A9 42), STA $D020 (8D 20 D0)
        app_state
            .load_binary(Addr(0x0800), vec![0xA9, 0x42, 0x8D, 0x20, 0xD0])
            .expect("load fixture");
        app_state.block_types = vec![BlockType::Code; 5];
        app_state.disassemble();

        let filters = SearchFilters::default();
        let results = search_disassembly(&app_state, "A9 ?? 8D", &filters, None, 10)
            .expect("wildcard hex search succeeds");
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].file_offset, Some(0));
        assert_eq!(results[0].address, Addr(0x0800));
    }
}
