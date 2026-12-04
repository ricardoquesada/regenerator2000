//! Disassembly execution context and inline cross-reference comment formatting.
//!
//! This module defines [`DisassemblyContext`] to hold read-only project state for the pipeline.
//! It also defines [`HandleArgs`] for per-iteration state and [`format_cross_references`] for
//! inline `"x-ref: $xxxx, $yyyy"` side comments.

use crate::state::{
    Addr, AddressMap, AnnotationManager, BlockType, DocumentSettings, EnumDefinition, Label,
    Location, RegionId, ResolutionTarget, SymbolicOffsetBase, XRef,
};
use std::collections::{BTreeMap, BTreeSet};

use super::formatter::Formatter;
use super::symbols::{self, ScopeNameMap};

/// Read-only context that holds all state references for a disassembly pass.
pub struct DisassemblyContext<'app> {
    /// Raw binary byte slice to disassemble.
    pub data: &'app [u8],
    /// Per-byte [`BlockType`] classification parallel to [`Self::data`].
    pub block_types: &'app [BlockType],
    /// Location-keyed map of user, system, and auto-generated [`Label`]s.
    pub labels: &'app BTreeMap<Location, Vec<Label>>,
    /// Authoritative [`AddressMap`] for mapping byte offsets and runtime addresses.
    pub address_map: &'app AddressMap,
    /// Document-level disassembly and formatting settings.
    pub settings: &'app DocumentSettings,
    /// Sparse per-location annotations (comments, immediate formats, bookmarks, scopes, enums,
    /// and Tier 1/Tier 2 symbolic offsets).
    pub annotations: &'app AnnotationManager,
    /// Inverted cross-reference index that maps target [`Location`]s to typed [`XRef`]s.
    pub cross_refs: &'app BTreeMap<Location, Vec<XRef>>,
    /// Inverted cross-reference index mapping physical `PreLabel` storage sites by [`RegionId`].
    pub pre_label_xrefs: &'app BTreeMap<RegionId, Vec<XRef>>,
    /// Inclusive `(start_offset, end_offset)` byte-offset ranges of collapsed blocks.
    pub collapsed_blocks: &'app [(usize, usize)],
    /// Set of locations with manual user block splitters.
    pub splitters: &'app BTreeSet<Location>,
    /// Pre-computed set of lexical scope end byte offsets for `O(log S)` boundary checks.
    pub scope_ends: &'app BTreeSet<usize>,

    /// Project-local enum definitions keyed by enum name.
    pub enums: &'app BTreeMap<String, EnumDefinition>,
    /// User-level global enum definitions keyed by enum name.
    pub user_global_enums: &'app BTreeMap<String, EnumDefinition>,
    /// Built-in platform enum definitions keyed by enum name.
    pub builtin_enums: &'app BTreeMap<String, EnumDefinition>,
}

/// Per-iteration values for the disassembly loop and block handlers.
pub struct HandleArgs<'ctx> {
    /// Current byte offset within [`DisassemblyContext::data`].
    pub pc: usize,
    /// Current effective 16-bit runtime [`Addr`] resolved via [`AddressMap`] for `pc`.
    pub address: Addr,
    /// Active assembler [`Formatter`] implementation.
    pub formatter: &'ctx dyn Formatter,
    /// Primary formatted label name at `address`, if any.
    pub label_name: Option<String>,
    /// Combined inline side comment (user or system side comment plus cross-references).
    pub side_comment: String,
    /// Optional preceding block comment at `address`.
    pub line_comment: Option<String>,
    /// Optional local label names within the current lexical scope.
    pub local_label_names: Option<&'ctx BTreeMap<Location, String>>,
    /// Optional map from scoped addresses to their enclosing scope names.
    pub label_scope_names: Option<&'ctx ScopeNameMap>,
    /// Name of the lexical scope that encloses `address`, if any.
    pub current_scope_name: Option<&'ctx str>,
    /// Enclosing [`RegionId`] when `pc` lies inside an explicit
    /// [`AddressRegion`](crate::state::AddressRegion).
    pub region_id: Option<RegionId>,
}

/// Enum definition name and matching variant name resolved for an operand value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedEnumValue {
    /// Name of the matching enum definition.
    pub enum_name: String,
    /// Variant identifier matching the literal value.
    pub variant_name: String,
}

/// Resolves `value` against the enum annotation at `location`.
///
/// Searches `enums`, `user_global_enums`, and `builtin_enums` in precedence order.
#[must_use]
pub(crate) fn resolve_enum_at(
    annotations: &AnnotationManager,
    enums: &BTreeMap<String, EnumDefinition>,
    user_global_enums: &BTreeMap<String, EnumDefinition>,
    builtin_enums: &BTreeMap<String, EnumDefinition>,
    location: Location,
    value: u16,
) -> Option<ResolvedEnumValue> {
    let entry = annotations.get(location)?;
    let enum_name = entry.enum_usage.as_ref()?;
    let enum_def = enums
        .get(enum_name)
        .or_else(|| user_global_enums.get(enum_name))
        .or_else(|| builtin_enums.get(enum_name))?;
    let variant = enum_def.variants.get(&value)?;
    Some(ResolvedEnumValue {
        enum_name: enum_name.clone(),
        variant_name: variant.clone(),
    })
}

impl DisassemblyContext<'_> {
    /// Resolves `value` against the enum annotation at byte `offset`.
    #[must_use]
    pub fn resolve_enum_value_at(&self, offset: usize, value: u16) -> Option<ResolvedEnumValue> {
        resolve_enum_at(
            self.annotations,
            self.enums,
            self.user_global_enums,
            self.builtin_enums,
            Location::Offset(offset),
            value,
        )
    }

    /// Returns `true` if byte `offset` is a manual splitter, scope start, or scope end.
    #[must_use]
    pub fn is_virtual_splitter_at_offset(&self, offset: usize) -> bool {
        let loc = Location::Offset(offset);
        self.splitters.contains(&loc)
            || self.annotations.is_scope_start(offset)
            || (self.scope_ends.contains(&offset)
                && offset
                    > self
                        .address_map
                        .span_bounds_at(offset, self.data.len())
                        .start)
    }

    /// Returns `true` when byte `offset` starts a new sub-block inside a split byte table.
    #[must_use]
    pub fn is_split_table_subblock_boundary_at_offset(&self, offset: usize) -> bool {
        self.is_virtual_splitter_at_offset(offset)
            || self
                .annotations
                .get(Location::Offset(offset))
                .is_some_and(|e| e.user_line_comment.is_some() || e.user_side_comment.is_some())
    }

    /// Returns `true` if byte `offset` forces a new line inside a multi-byte data block.
    #[must_use]
    pub fn breaks_data_group_at_offset(&self, offset: usize) -> bool {
        let loc = Location::Offset(offset);
        // Ignore labels suppressed by an active Tier 2 `address_offset` so internal struct
        // fields (`struct_base + 1..N`) stay grouped cleanly unless split or commented.
        let has_unsuppressed_label = self.labels.contains_key(&loc)
            && !symbols::has_active_address_offset(
                loc,
                self.labels,
                self.annotations,
                self.address_map,
            );
        has_unsuppressed_label || self.is_split_table_subblock_boundary_at_offset(offset)
    }

    /// Builds the inline side comment for `loc` from annotations and cross-references.
    #[must_use]
    pub fn side_comment_at(&self, loc: Location, comment_prefix: &str) -> String {
        let mut comment_parts = Vec::new();

        if let Some(entry) = self.annotations.get(loc) {
            if let Some(user_comment) = &entry.user_side_comment {
                comment_parts.push(user_comment.clone());
            } else if let Some(sys_comment) = &entry.system_comment {
                comment_parts.push(sys_comment.clone());
            }
        }

        if let Some(refs) = self.cross_refs.get(&loc)
            && !refs.is_empty()
            && self.settings.max_xref_count > 0
        {
            comment_parts.push(format_cross_references(refs, self.settings.max_xref_count));
        }

        if comment_parts.is_empty() {
            return String::new();
        }
        if comment_parts.len() == 1 {
            return comment_parts.remove(0);
        }
        let separator = format!(" {comment_prefix} ");
        comment_parts.join(&separator)
    }

    /// Resolves `target_addr` referenced from `site_loc` through [`AddressMap::resolve_target`],
    /// honoring any per-site `target_region` pin on `site_loc`.
    #[must_use]
    pub fn resolve_target_for_site(
        &self,
        site_loc: Location,
        target_addr: Addr,
    ) -> ResolutionTarget {
        let pinned_space = self.annotations.get(site_loc).and_then(|e| e.target_region);
        self.address_map.resolve_target(
            site_loc.offset(),
            target_addr,
            pinned_space,
            self.data.len(),
        )
    }

    /// Gets a descriptive comment for a [`SymbolicOffsetBase`], when backed by a [`Location`].
    #[must_use]
    pub fn target_comment_for_base(&self, base: SymbolicOffsetBase) -> Option<&str> {
        match base {
            SymbolicOffsetBase::Location(loc) => self.target_comment_at(loc),
            SymbolicOffsetBase::PreLabel(_) => None,
        }
    }

    /// Gets a descriptive comment for a [`Location`], preferring system comments on code targets.
    #[must_use]
    pub fn target_comment_at(&self, target_loc: Location) -> Option<&str> {
        let entry = self.annotations.get(target_loc)?;
        let is_code_target = target_loc
            .offset()
            .and_then(|off| self.block_types.get(off))
            .is_some_and(|bt| *bt == BlockType::Code);

        if is_code_target {
            entry.system_comment.as_deref()
        } else {
            entry
                .user_side_comment
                .as_deref()
                .or(entry.system_comment.as_deref())
        }
    }
}

/// Formats a slice of typed [`XRef`]s into an inline side comment (`"x-ref: $xxxx, $yyyy"`).
///
/// This function extracts, sorts, and deduplicates `r.from` addresses before it truncates to
/// `max_count`. Each source address appears once even when it has multiple
/// [`XRefKind`](crate::state::XRefKind) values.
///
/// Returns an empty `String` if `refs` is empty or `max_count == 0`.
///
/// # Examples
/// ```
/// use regenerator2000_core::disassembler::context::format_cross_references;
/// use regenerator2000_core::state::{Addr, XRef, XRefKind};
///
/// let refs = [
///     XRef::new(Addr(0x2000), XRefKind::Write),
///     XRef::new(Addr(0x1000), XRefKind::Read),
/// ];
/// assert_eq!(format_cross_references(&refs, 4), "x-ref: $1000, $2000");
/// assert_eq!(format_cross_references(&refs, 1), "x-ref: $1000, ...");
/// ```
#[must_use]
pub fn format_cross_references(refs: &[XRef], max_count: usize) -> String {
    if refs.is_empty() || max_count == 0 {
        return String::new();
    }

    // Inline side comments keep `"x-ref: $xxxx, $yyyy"` without badges because TUI and IR
    // navigation parsers split on `", "` and parse bare hex addresses.
    // `FindReferencesDialog` and MCP tools expose the typed `[R]`/`[W]`/`[R/W]`/`[C]`/`[J]`/`[O]` badges.
    // Deduplicate source addresses so multi-kind edges from one address do not repeat `$xxxx`.
    let mut all_refs: Vec<Addr> = refs.iter().map(|r| r.from).collect();
    all_refs.sort_unstable();
    all_refs.dedup();

    let refs_str: Vec<String> = all_refs
        .iter()
        .take(max_count)
        .map(|r| format!("${r:04x}"))
        .collect();

    let suffix = if all_refs.len() > max_count {
        ", ..."
    } else {
        ""
    };

    format!("x-ref: {}{}", refs_str.join(", "), suffix)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::XRefKind;

    #[test]
    fn test_format_cross_references_accepts_typed_xref_slice() {
        let refs = vec![
            XRef::new(Addr(0x2000), XRefKind::Write),
            XRef::new(Addr(0x1000), XRefKind::Read),
            XRef::new(Addr(0x1000), XRefKind::Offset),
            XRef::new(Addr(0x3000), XRefKind::Call),
        ];
        assert_eq!(
            format_cross_references(&refs, 2),
            "x-ref: $1000, $2000, ..."
        );
        assert_eq!(
            format_cross_references(&refs, 5),
            "x-ref: $1000, $2000, $3000"
        );
        assert_eq!(format_cross_references(&refs, 0), "");
        assert_eq!(format_cross_references(&[], 5), "");
    }
}
