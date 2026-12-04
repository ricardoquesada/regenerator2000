//! Block range queries, splitter management, Blocks View item construction, and preamble generation.
//!
//! Provides [`AppState`] methods for [`BlockType`] range queries, splitters, [`BlockItem`]
//! lists, and preamble [`DisassemblyLine`] generation. Preamble generation omits addresses bound
//! to an active Tier 2 `address_offset`.

use super::address_map::{ExternalSpace, Location};
use super::app_state::{AppState, BlockItem};
use super::project::{self, Block};
use super::types::{
    Addr, AddrSpan, BlockItemTarget, BlockType, ExternalXRefs, LabelType, OffsetSpan,
};
use crate::commands::Command;
use crate::disassembler::context;
use crate::disassembler::formatter::Formatter;
use crate::disassembler::{self, DisassemblyLine, DisassemblyLineKind, symbols};
use std::collections::{BTreeSet, HashSet};

/// Preamble [`DisassemblyLine`] paired with its optional canonical [`Location`].
#[derive(Debug, Clone)]
pub(crate) struct ExternalLabelLine {
    /// Source [`Location`] when the line represents a concrete equate entry.
    pub(crate) location: Option<Location>,
    /// Formatted disassembly preamble line.
    pub(crate) line: DisassemblyLine,
}

/// Builds a synthetic header, enum, or blank [`DisassemblyLine`] at address `$0000` with `mnemonic`.
#[must_use]
fn header_line(mnemonic: String, kind: DisassemblyLineKind) -> DisassemblyLine {
    DisassemblyLine {
        address: Addr::ZERO,
        bytes: Vec::new(),
        mnemonic,
        operand: String::new(),
        comment: String::new(),
        line_comment: None,
        label: None,
        opcode: None,
        show_bytes: true,
        target_address: None,
        external_label_address: None,
        is_collapsed: false,
        kind,
        file_offset: None,
        region_id: None,
    }
}

impl AppState {
    /// Compresses [`AppState::block_types`] and [`AppState::collapsed_blocks`] into contiguous [`Block`] spans.
    #[must_use]
    pub fn compressed_blocks(&self) -> Vec<Block> {
        project::compress_block_types(&self.block_types, &self.collapsed_blocks)
    }

    /// Returns the inclusive [`OffsetSpan`] of the contiguous [`BlockType`]
    /// sub-block containing byte `offset`, stopping at virtual splitters and
    /// [`AddressRegion`](super::address_map::AddressRegion) boundaries.
    ///
    /// Returns `None` if `offset >= self.block_types.len()`.
    #[must_use]
    pub fn block_range_at_offset(&self, offset: usize) -> Option<OffsetSpan> {
        if offset >= self.block_types.len() {
            return None;
        }

        let space_bounds = self
            .address_map
            .span_bounds_at(offset, self.block_types.len());
        let target_type = self.block_types[offset];
        let mut start = offset;
        let mut end = offset;

        while start > space_bounds.start
            && self.block_types[start - 1] == target_type
            && !self.is_virtual_splitter_at_offset(start)
        {
            start -= 1;
        }

        while end + 1 < space_bounds.end
            && self.block_types[end + 1] == target_type
            && !self.is_virtual_splitter_at_offset(end + 1)
        {
            end += 1;
        }

        Some(OffsetSpan { start, end })
    }

    /// Returns the inclusive [`AddrSpan`] (`start..=end`) of the contiguous [`BlockType`] sub-block
    /// at `address`.
    ///
    /// The scan stops at any boundary where [`AppState::is_virtual_splitter_at_offset`] returns `true`
    /// or at an [`AddressRegion`](super::address_map::AddressRegion) boundary. Returns `None` if `address` is outside the loaded
    /// binary range.
    #[must_use]
    pub fn block_range(&self, address: Addr) -> Option<AddrSpan> {
        let origin = self.origin();
        if address < origin {
            return None;
        }
        let index = address.offset_from(origin);
        let span = self.block_range_at_offset(index)?;

        let start_addr = self
            .address_map
            .offset_to_addr(span.start)
            .unwrap_or_else(|| self.address_map.physical_addr(span.start));
        let end_addr = self
            .address_map
            .offset_to_addr(span.end)
            .unwrap_or_else(|| self.address_map.physical_addr(span.end));

        Some(AddrSpan {
            start: start_addr,
            end: end_addr,
        })
    }

    /// Sets `new_type` on the byte range covered by `selection_start..=cursor_index`.
    ///
    /// When `selection_start` is `None`, this method updates only the line at `cursor_index`.
    /// It then rebuilds the disassembly and returns the applied
    /// [`Command::SetBlockType`].
    /// Returns `None` if the selected lines contain no binary bytes or fall outside [`AppState::block_types`].
    pub fn set_block_type_region(
        &mut self,
        new_type: BlockType,
        selection_start: Option<usize>,
        cursor_index: usize,
    ) -> Option<Command> {
        let range_opt = if let Some(selection_start) = selection_start {
            let (s, e) = if selection_start < cursor_index {
                (selection_start, cursor_index)
            } else {
                (cursor_index, selection_start)
            };
            let len = self.disassembly.len();
            if s < len {
                let clamped_e = e.min(len - 1);
                self.disassembly
                    .get(s..=clamped_e)
                    .and_then(|slice| crate::navigation::slice_byte_offset_range(self, slice))
            } else {
                None
            }
        } else {
            self.disassembly
                .get(cursor_index)
                .and_then(|line| crate::navigation::line_byte_offset_range(self, line))
        };

        if let Some(raw_range) = range_opt {
            let max_len = self.block_types.len();
            let start = raw_range.start;
            let end = raw_range.end.min(max_len);
            if start < end {
                let range = start..end;
                let old_types = self.block_types[range.clone()].to_vec();

                let command = Command::SetBlockType {
                    range,
                    new_type,
                    old_types,
                };

                command.apply(self);
                self.disassemble();
                return Some(command);
            }
        }
        None
    }

    /// Toggles a manual splitter at `location` in [`AppState::splitters`] and rebuilds the disassembly.
    pub fn toggle_splitter_at(&mut self, location: Location) {
        if self.splitters.contains(&location) {
            self.splitters.remove(&location);
        } else {
            self.splitters.insert(location);
        }
        self.disassemble();
    }

    /// Toggles a manual splitter at `address` in [`AppState::splitters`] and rebuilds the disassembly.
    pub fn toggle_splitter(&mut self, address: Addr) {
        let loc = self.addr_to_location_fallback(address);
        self.toggle_splitter_at(loc);
    }

    /// Builds the sorted list of [`BlockItem`] entries (`RegionHeader`, `Scope`, `Splitter`, and
    /// `Block`) for the Blocks View, splitting blocks at manual splitters, scope boundaries, and
    /// [`AddressRegion`](super::address_map::AddressRegion) boundaries.
    #[must_use]
    pub fn blocks_view_items(&self) -> Vec<BlockItem> {
        let compressed_blocks = self.compressed_blocks();
        let has_scopes = !self.annotations.scopes().is_empty();
        let has_regions = !self.address_map.regions().is_empty();
        let mut items = Vec::with_capacity(
            compressed_blocks.len()
                + self.splitters.len()
                + self.annotations.scopes().len()
                + self.address_map.regions().len(),
        );

        let manual_splitter_offsets: BTreeSet<usize> = self
            .splitters
            .iter()
            .filter_map(|&loc| loc.offset())
            .filter(|&off| off < self.raw_data.len())
            .collect();
        let mut virtual_splitters = BTreeSet::new();
        if !manual_splitter_offsets.is_empty() || has_scopes || has_regions {
            virtual_splitters.extend(manual_splitter_offsets.iter().copied());
            virtual_splitters.extend(self.annotations.scopes().keys().copied());
            virtual_splitters.extend(self.annotations.scope_ends_set().iter().copied());
            for region in self.address_map.regions() {
                virtual_splitters.insert(region.file_start);
                virtual_splitters.insert(region.file_end);
            }
        }

        let display_addr = |off: usize| -> Addr {
            self.address_map
                .offset_to_addr(off)
                .unwrap_or_else(|| self.address_map.physical_addr(off))
        };

        // Convert compressed blocks to our list, splicing in splitters and region boundaries.
        for block in compressed_blocks {
            let current_end_idx = block.end;
            let mut sub_block_start = block.start;

            if !virtual_splitters.is_empty() {
                for &splitter_idx in virtual_splitters.range(block.start..=block.end) {
                    if splitter_idx < sub_block_start || splitter_idx > current_end_idx {
                        continue;
                    }

                    if splitter_idx > sub_block_start {
                        let end_off = splitter_idx - 1;
                        items.push(BlockItem::Block {
                            start: display_addr(sub_block_start),
                            end: display_addr(end_off),
                            file_start: sub_block_start,
                            file_end: end_off,
                            type_: block.type_,
                            collapsed: block.collapsed,
                        });
                    }

                    if manual_splitter_offsets.contains(&splitter_idx) {
                        items.push(BlockItem::Splitter {
                            addr: display_addr(splitter_idx),
                            location: Location::Offset(splitter_idx),
                        });
                    }

                    sub_block_start = splitter_idx;
                }
            }

            if sub_block_start <= current_end_idx {
                items.push(BlockItem::Block {
                    start: display_addr(sub_block_start),
                    end: display_addr(current_end_idx),
                    file_start: sub_block_start,
                    file_end: current_end_idx,
                    type_: block.type_,
                    collapsed: block.collapsed,
                });
            }
        }

        if has_regions {
            for region in self.address_map.regions() {
                items.push(BlockItem::RegionHeader(region.clone()));
            }
        }

        if has_scopes {
            for (&start_off, &end_off) in self.annotations.scopes() {
                let start_addr = display_addr(start_off);
                let end_addr = display_addr(end_off);
                let name = self
                    .labels
                    .get(&Location::Offset(start_off))
                    .and_then(|l| l.first().map(|l| l.name.clone()));
                items.push(BlockItem::Scope {
                    start: start_addr,
                    end: end_addr,
                    file_start: start_off,
                    file_end: end_off,
                    name,
                });
            }
        }

        if has_scopes || has_regions {
            // Sort items by byte offset, breaking ties with `type_rank` (`RegionHeader` = 0,
            // `Scope` = 1, `Splitter` = 2, `Block` = 3) so region and scope headers precede
            // nested splitters and blocks.
            items.sort_by_key(|item| match item {
                BlockItem::RegionHeader(region) => (region.file_start, 0u8),
                BlockItem::Scope { file_start, .. } => (*file_start, 1u8),
                BlockItem::Splitter { location, .. } => {
                    (location.offset().unwrap_or(usize::MAX), 2u8)
                }
                BlockItem::Block { file_start, .. } => (*file_start, 3u8),
            });
        }

        items
    }

    /// Returns the index in `items` that matches byte `offset`.
    ///
    /// When `target` is [`BlockItemTarget::Splitter`], this method matches a [`BlockItem::Splitter`]
    /// at `Location::Offset(offset)` or a [`BlockItem::Scope`] that contains `offset`. When
    /// `target` is [`BlockItemTarget::BlockOrScope`], it matches the first [`BlockItem::Scope`] or
    /// [`BlockItem::Block`] whose inclusive byte range `file_start..=file_end` contains `offset`.
    #[must_use]
    pub fn find_block_index_for_offset(
        items: &[BlockItem],
        offset: usize,
        target: BlockItemTarget,
    ) -> Option<usize> {
        let match_splitter = target == BlockItemTarget::Splitter;
        items.iter().position(|item| match item {
            BlockItem::RegionHeader(_) => false,
            BlockItem::Block {
                file_start,
                file_end,
                ..
            } => !match_splitter && offset >= *file_start && offset <= *file_end,
            BlockItem::Splitter { location, .. } => {
                match_splitter && *location == Location::Offset(offset)
            }
            BlockItem::Scope {
                file_start,
                file_end,
                ..
            } => offset >= *file_start && offset <= *file_end,
        })
    }

    /// Returns the index in [`AppState::blocks_view_items`] that matches byte `offset`.
    #[must_use]
    pub fn block_index_for_offset(&self, offset: usize, target: BlockItemTarget) -> Option<usize> {
        let items = self.blocks_view_items();
        Self::find_block_index_for_offset(&items, offset, target)
    }

    /// Returns the index in `items` that matches `address`.
    ///
    /// When `target` is [`BlockItemTarget::Splitter`], this method matches a [`BlockItem::Splitter`]
    /// at `address` or a [`BlockItem::Scope`] that contains `address`. When `target` is
    /// [`BlockItemTarget::BlockOrScope`], it matches the first [`BlockItem::Scope`] or
    /// [`BlockItem::Block`] whose inclusive range `start..=end` contains `address`.
    #[must_use]
    pub fn find_block_index_in_items(
        items: &[BlockItem],
        address: Addr,
        target: BlockItemTarget,
    ) -> Option<usize> {
        let match_splitter = target == BlockItemTarget::Splitter;
        items.iter().position(|item| match item {
            BlockItem::RegionHeader(_) => false,
            BlockItem::Block { start, end, .. } => {
                if !match_splitter {
                    let s = *start;
                    let e = *end;
                    if s <= e {
                        address >= s && address <= e
                    } else {
                        address >= s || address <= e
                    }
                } else {
                    false
                }
            }
            BlockItem::Splitter { addr, .. } => match_splitter && *addr == address,
            BlockItem::Scope { start, end, .. } => {
                let s = *start;
                let e = *end;
                if s <= e {
                    address >= s && address <= e
                } else {
                    address >= s || address <= e
                }
            }
        })
    }

    /// Returns the index in [`AppState::blocks_view_items`] that matches `address`.
    ///
    /// When `target` is [`BlockItemTarget::Splitter`], this method matches a [`BlockItem::Splitter`]
    /// at `address` or a [`BlockItem::Scope`] that contains `address`. When `target` is
    /// [`BlockItemTarget::BlockOrScope`], it matches the first [`BlockItem::Scope`] or
    /// [`BlockItem::Block`] whose inclusive range `start..=end` contains `address`.
    #[must_use]
    pub fn block_index_for_address(&self, address: Addr, target: BlockItemTarget) -> Option<usize> {
        let items = self.blocks_view_items();
        Self::find_block_index_in_items(&items, address, target)
    }

    /// Builds a single external label equate [`DisassemblyLine`] with side comments and optional cross-references.
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    fn format_external_label_line(
        &self,
        loc: Location,
        addr: u16,
        name: &str,
        is_zp: bool,
        xrefs: ExternalXRefs,
        cp: &str,
        formatter: &dyn Formatter,
    ) -> DisassemblyLine {
        let mut comment_parts = Vec::new();
        if let Some(entry) = self.annotations.get(loc) {
            if let Some(ref user_comment) = entry.user_side_comment {
                comment_parts.push(user_comment.clone());
            } else if let Some(ref sys_comment) = entry.system_comment {
                comment_parts.push(sys_comment.clone());
            }
        }

        if xrefs == ExternalXRefs::Include
            && let Some(refs) = self.cross_refs.get(&loc)
            && !refs.is_empty()
            && self.settings.max_xref_count > 0
        {
            comment_parts.push(context::format_cross_references(
                refs,
                self.settings.max_xref_count,
            ));
        }

        let comment = comment_parts.join(&format!(" {cp} "));

        let region_id = match loc {
            Location::External {
                space: ExternalSpace::Isolated(rid),
                ..
            } => Some(rid),
            Location::Offset(off) => self.address_map.region_at_offset(off).map(|r| r.id),
            Location::External {
                space: ExternalSpace::Base,
                ..
            } => None,
        };

        DisassemblyLine {
            address: Addr(addr),
            bytes: Vec::new(),
            mnemonic: formatter.format_definition(name, addr, is_zp),
            operand: String::new(),
            comment,
            line_comment: None,
            label: None,
            opcode: None,
            show_bytes: true,
            target_address: None,
            external_label_address: Some(Addr(addr)),
            is_collapsed: false,
            kind: DisassemblyLineKind::ExternalEquate(Addr(addr)),
            file_offset: None,
            region_id,
        }
    }

    /// Generates preamble [`DisassemblyLine`] items for all external and [`BlockType::ExternalFile`]
    /// labels using the active assembler formatter.
    #[must_use]
    pub fn external_label_definitions(&self, xrefs: ExternalXRefs) -> Vec<DisassemblyLine> {
        let formatter = self.formatter();
        self.external_label_definitions_with_formatter(xrefs, formatter.as_ref())
    }

    /// Generates preamble [`DisassemblyLine`] items for external and [`BlockType::ExternalFile`] labels.
    ///
    /// Omits addresses with an active Tier 2 `address_offset` so displaced bytes never emit orphan
    /// equates such as `zpa_FC = $fc`. Recomputes the prefix legend from the remaining visible
    /// symbols, and appends inline cross-reference summaries when `xrefs` is
    /// [`ExternalXRefs::Include`].
    #[must_use]
    pub fn external_label_definitions_with_formatter(
        &self,
        xrefs: ExternalXRefs,
        formatter: &dyn Formatter,
    ) -> Vec<DisassemblyLine> {
        self.external_label_definitions_with_locations(xrefs, formatter)
            .into_iter()
            .map(|entry| entry.line)
            .collect()
    }

    /// Generates preamble [`ExternalLabelLine`] items for external and
    /// [`BlockType::ExternalFile`] labels using `formatter`.
    ///
    /// Equate rows carry `Some(loc)` so the exporter IR can preserve [`Location`] identity
    /// (`ExternalSpace::Base`, `ExternalSpace::Isolated(rid)`, or `Location::Offset`) for
    /// cross-references and HTML anchors.
    #[must_use]
    pub(crate) fn external_label_definitions_with_locations(
        &self,
        xrefs: ExternalXRefs,
        formatter: &dyn Formatter,
    ) -> Vec<ExternalLabelLine> {
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum ExtGroup {
            ZpField,
            ZpAbs,
            ZpPtr,
            Field,
            Abs,
            Ptr,
            ExtJump,
            Other,
        }

        let mut candidates: Vec<(Location, Addr, LabelType, &String)> = Vec::new();

        for (&loc, labels) in &self.labels {
            let Some(addr) = self.location_to_addr(loc) else {
                continue;
            };
            if matches!(loc, Location::External { .. })
                && !symbols::has_active_address_offset(
                    loc,
                    &self.labels,
                    &self.annotations,
                    &self.address_map,
                )
                && let Some(label) =
                    disassembler::resolve_label(labels, addr.into(), &self.settings)
            {
                candidates.push((loc, addr, label.label_type, &label.name));
            }
        }

        let mut seen_names = HashSet::new();
        let mut all_externals = Vec::new();

        for item in candidates {
            let name = item.3;
            if !seen_names.contains(name) {
                seen_names.insert(name);
                all_externals.push(item);
            }
        }

        // Determine which prefix types are actually present among external labels,
        // then build a merged flat list sorted by address.
        let mut flat: Vec<(Location, u16, &String, ExtGroup, bool)> = Vec::new(); // (loc, addr, name, group, is_zp)
        for (loc, addr, l_type, name) in all_externals {
            let (group, is_zp) = match l_type {
                LabelType::ZeroPageField => (ExtGroup::ZpField, true),
                LabelType::ZeroPageAbsoluteAddress => (ExtGroup::ZpAbs, true),
                LabelType::ZeroPagePointer => (ExtGroup::ZpPtr, true),
                LabelType::Field => (ExtGroup::Field, false),
                LabelType::AbsoluteAddress => (ExtGroup::Abs, false),
                LabelType::Pointer => (ExtGroup::Ptr, false),
                LabelType::ExternalJump => (ExtGroup::ExtJump, false),
                _ => (ExtGroup::Other, addr.0 <= 0xFF),
            };
            flat.push((loc, addr.0, name, group, is_zp));
        }

        // Collect labels whose offsets fall inside ExternalFile blocks (likewise suppressing
        // internal struct/field offsets bound via Tier 2 `address_offset`).
        let mut ext_file_labels: Vec<(Location, u16, &String)> = Vec::new();
        {
            let mut seen: HashSet<&String> = HashSet::new();
            for (&loc, labels) in &self.labels {
                let Location::Offset(offset) = loc else {
                    continue;
                };
                let Some(addr) = self.address_map.offset_to_addr(offset) else {
                    continue;
                };
                if !symbols::has_active_address_offset(
                    loc,
                    &self.labels,
                    &self.annotations,
                    &self.address_map,
                ) && !(formatter.supports_scopes() && self.annotations.is_scope_start(offset))
                    && offset < self.block_types.len()
                    && self.block_types[offset] == BlockType::ExternalFile
                    && let Some(label) =
                        disassembler::resolve_label(labels, addr.into(), &self.settings)
                    && seen.insert(&label.name)
                {
                    ext_file_labels.push((loc, addr.0, &label.name));
                }
            }
        }

        // Sort the flat list by address.
        flat.sort_by_key(|(loc, a, _, _, _)| (*a, *loc));
        ext_file_labels.sort_by_key(|(loc, a, _)| (*a, *loc));

        let mut lines: Vec<ExternalLabelLine> = Vec::new();

        if flat.is_empty() && ext_file_labels.is_empty() {
            return lines;
        }

        let cp = formatter.comment_prefix();

        // Build legend lines for every prefix type that appears in the data.
        let legend_entries: &[(&str, &str, ExtGroup)] = &[
            ("zpf_", "Zero Page Field", ExtGroup::ZpField),
            ("zpa_", "Zero Page Absolute Address", ExtGroup::ZpAbs),
            ("zpp_", "Zero Page Pointer", ExtGroup::ZpPtr),
            ("f_  ", "Field", ExtGroup::Field),
            ("a_  ", "Absolute Address", ExtGroup::Abs),
            ("p_  ", "Pointer", ExtGroup::Ptr),
            ("e_  ", "External Jump", ExtGroup::ExtJump),
            ("L_  ", "Other / User-defined", ExtGroup::Other),
        ];

        // Header comment: "EXTERNAL LABELS"
        lines.push(ExternalLabelLine {
            location: None,
            line: header_line(
                format!("{cp} EXTERNAL LABELS"),
                DisassemblyLineKind::HeaderComment,
            ),
        });

        // Legend: one line per prefix type that is actually used.
        for (prefix, description, group) in legend_entries {
            if flat.iter().any(|(_, _, _, g, _)| g == group) {
                lines.push(ExternalLabelLine {
                    location: None,
                    line: header_line(
                        format!("{cp}   {prefix} = {description}"),
                        DisassemblyLineKind::HeaderComment,
                    ),
                });
            }
        }
        if !ext_file_labels.is_empty() {
            lines.push(ExternalLabelLine {
                location: None,
                line: header_line(
                    format!("{cp}   (ext) = External File Label"),
                    DisassemblyLineKind::HeaderComment,
                ),
            });
        }

        // Blank separator line after legend.
        lines.push(ExternalLabelLine {
            location: None,
            line: header_line(String::new(), DisassemblyLineKind::Blank),
        });

        // Emit all flat external labels in address order.
        for (loc, addr, name, _, is_zp) in flat {
            lines.push(ExternalLabelLine {
                location: Some(loc),
                line: self.format_external_label_line(loc, addr, name, is_zp, xrefs, cp, formatter),
            });
        }

        // Emit external-file labels after all the others.
        for (loc, addr, name) in ext_file_labels {
            lines.push(ExternalLabelLine {
                location: Some(loc),
                line: self.format_external_label_line(loc, addr, name, false, xrefs, cp, formatter),
            });
        }

        // Trailing blank line.
        lines.push(ExternalLabelLine {
            location: None,
            line: header_line(String::new(), DisassemblyLineKind::Blank),
        });

        lines
    }

    /// Generates preamble [`DisassemblyLine`] items for all enums referenced in the project
    /// using the active assembler formatter.
    #[must_use]
    pub fn enum_definition_lines(&self) -> Vec<DisassemblyLine> {
        let formatter = self.formatter();
        self.enum_definition_lines_with_formatter(formatter.as_ref())
    }

    /// Generates preamble [`DisassemblyLine`] items for all enums referenced in the project
    /// using `formatter`.
    #[must_use]
    pub fn enum_definition_lines_with_formatter(
        &self,
        formatter: &dyn Formatter,
    ) -> Vec<DisassemblyLine> {
        let mut lines = Vec::new();

        // Find unique used enums
        let mut used_enum_names: BTreeSet<String> = BTreeSet::new();
        for name in self
            .annotations
            .iter()
            .filter_map(|(_, entry)| entry.enum_usage.as_ref())
        {
            used_enum_names.insert(name.clone());
        }

        if used_enum_names.is_empty() {
            return lines;
        }

        let cp = formatter.comment_prefix();

        // Header: "ENUMS"
        lines.push(header_line(
            format!("{cp} ENUMS"),
            DisassemblyLineKind::HeaderComment,
        ));

        for enum_name in used_enum_names {
            if let Some(enum_def) = self.enum_definition(&enum_name) {
                // Separator line before each enum definition
                lines.push(header_line(
                    format!("{cp}   Enum: {}", enum_def.name),
                    DisassemblyLineKind::HeaderComment,
                ));

                let enum_block = formatter.format_enum_definition(enum_def);
                for block_line in enum_block.lines() {
                    lines.push(header_line(
                        block_line.to_string(),
                        DisassemblyLineKind::EnumDefinition,
                    ));
                }
            }
        }

        // Trailing blank line
        lines.push(header_line(String::new(), DisassemblyLineKind::Blank));

        lines
    }
}

#[cfg(test)]
mod tests {
    use super::super::address_map::Location;
    use super::super::app_state::{AppState, SplitTablePair};
    use super::super::types::{
        Addr, AddrSpan, Assembler, BlockType, EnumDefinition, ExternalXRefs, LabelKind, LabelType,
        OffsetSpan, XRef, XRefKind,
    };
    use std::time::Instant;

    #[test]
    fn test_get_block_range_respects_splitters() {
        let mut app_state = AppState::new();
        app_state.set_origin(Addr(0x1000));

        // All bytes
        app_state.raw_data = vec![0xEA; 10];
        app_state.block_types = vec![BlockType::DataByte; 10];

        // Splitter at $1005
        app_state.splitters.insert(Location::Offset(5));

        // Query $1003 → block should be $1000..$1004 (stops before splitter)
        let range1 = app_state.block_range(Addr(0x1003));
        assert_eq!(
            range1,
            Some(AddrSpan {
                start: Addr(0x1000),
                end: Addr(0x1004)
            })
        );

        // Query $1005 → block should be $1005..$1009 (starts at splitter)
        let range2 = app_state.block_range(Addr(0x1005));
        assert_eq!(
            range2,
            Some(AddrSpan {
                start: Addr(0x1005),
                end: Addr(0x1009)
            })
        );
    }

    #[test]
    fn test_collapse_respects_splitter() {
        let mut app_state = AppState::new();
        app_state.set_origin(Addr(0x1000));
        // 10 data bytes: $1000–$1009
        app_state.raw_data = vec![0x00; 10];
        app_state.block_types = vec![BlockType::DataByte; 10];
        // Splitter at $1005 splits the block into $1000–$1004 and $1005–$1009
        app_state.splitters.insert(Location::Offset(5));
        app_state.disassemble();

        // Collapse only the first sub-block ($1000–$1004) using block_range
        let span1 = app_state
            .block_range(Addr(0x1000))
            .expect("block range at $1000 should exist");
        assert_eq!(span1.start, Addr(0x1000));
        assert_eq!(span1.end, Addr(0x1004));

        let start_offset = span1.start.offset_from(app_state.origin());
        let end_offset = span1.end.offset_from(app_state.origin());
        app_state.collapsed_blocks.push((start_offset, end_offset));
        app_state.disassemble();

        // The second sub-block ($1005–$1009) must NOT be collapsed
        let span2 = app_state
            .block_range(Addr(0x1005))
            .expect("block range at $1005 should exist");
        assert_eq!(span2.start, Addr(0x1005));
        assert_eq!(span2.end, Addr(0x1009));
        let start2_offset = span2.start.offset_from(app_state.origin());
        assert!(
            !app_state
                .collapsed_blocks
                .iter()
                .any(|(s, _)| *s == start2_offset),
            "Second sub-block ($1005–$1009) should not be collapsed"
        );
    }

    #[test]
    fn test_set_block_type_lohi_creates_labels() {
        let mut app_state = AppState::new();
        app_state.set_origin(Addr(0xC000));

        // 4 bytes: two pairs (lo/hi for $1234 and $5678)
        app_state.raw_data = vec![0x34, 0x12, 0x78, 0x56];
        app_state.block_types = vec![BlockType::DataByte; 4];
        app_state.disassemble();

        // Set as LoHiAddress
        app_state.set_block_type_region(BlockType::LoHiAddress, Some(0), 3);

        // Verify block types changed
        for bt in &app_state.block_types {
            assert_eq!(*bt, BlockType::LoHiAddress);
        }
    }

    #[test]
    fn test_get_external_label_definitions_includes_xrefs() {
        use super::super::project::Label;
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        state.raw_data = vec![0xEA];
        state.block_types = vec![BlockType::Code; 1];

        let loc_d020 = Location::external_base(Addr(0xD020));
        // Add external label at $D020
        state.labels.insert(
            loc_d020,
            vec![Label {
                name: "VIC_BORDER".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::Field,
            }],
        );

        // Add X-Ref to $D020 from $1000
        state
            .cross_refs
            .insert(loc_d020, vec![XRef::new(Addr(0x1000), XRefKind::Read)]);
        state.settings.max_xref_count = 5;

        // Test with include_xrefs = ExternalXRefs::Include
        let lines_with = state.external_label_definitions(ExternalXRefs::Include);
        let border_line_with = lines_with
            .iter()
            .find(|l| l.external_label_address == Some(Addr(0xD020)))
            .expect("external equate line for $D020 should exist");
        assert!(
            border_line_with.comment.contains("x-ref:"),
            "Should contain X-Ref info"
        );

        // Test with include_xrefs = ExternalXRefs::Omit
        let lines_without = state.external_label_definitions(ExternalXRefs::Omit);
        let border_line_without = lines_without
            .iter()
            .find(|l| l.external_label_address == Some(Addr(0xD020)))
            .expect("external equate line for $D020 should exist");
        assert!(
            !border_line_without.comment.contains("ref from:"),
            "Should NOT contain X-Ref info"
        );
    }

    #[test]
    fn test_is_virtual_splitter_manual_and_scopes() {
        let mut app_state = AppState::new();
        app_state.set_origin(Addr(0x1000));
        app_state.raw_data = vec![0xEA; 0x30];
        app_state.block_types = vec![BlockType::Code; 0x30];

        // Empty state fast-path
        assert!(!app_state.is_virtual_splitter(Addr(0x1005)));

        // Manual splitter at $1005
        app_state.splitters.insert(Location::Offset(5));
        // Scope [$1010..=$101F], so exclusive end is $1020
        app_state
            .annotations
            .update(Location::Offset(0x10), |e| e.scope = Some(0x1F));

        assert!(app_state.is_virtual_splitter(Addr(0x1005)));
        assert!(app_state.is_virtual_splitter(Addr(0x1010)));
        assert!(app_state.is_virtual_splitter(Addr(0x1020)));

        assert!(!app_state.is_virtual_splitter(Addr(0x1000)));
        assert!(!app_state.is_virtual_splitter(Addr(0x1004)));
        assert!(!app_state.is_virtual_splitter(Addr(0x1015)));
        assert!(!app_state.is_virtual_splitter(Addr(0x101F)));
        assert!(!app_state.is_virtual_splitter(Addr(0x1021)));
    }

    #[test]
    fn test_get_block_range_respects_scopes_and_splitters() {
        let mut app_state = AppState::new();
        app_state.set_origin(Addr(0x1000));
        app_state.raw_data = vec![0x00; 32];
        app_state.block_types = vec![BlockType::DataByte; 32];

        // Scope $1008..=$100F (virtual splitters at $1008 and $1010)
        app_state
            .annotations
            .update(Location::Offset(8), |e| e.scope = Some(0x0F));
        // Manual splitter at $1018
        app_state.splitters.insert(Location::Offset(0x18));

        assert_eq!(
            app_state.block_range(Addr(0x1002)),
            Some(AddrSpan {
                start: Addr(0x1000),
                end: Addr(0x1007)
            })
        );
        assert_eq!(
            app_state.block_range(Addr(0x1008)),
            Some(AddrSpan {
                start: Addr(0x1008),
                end: Addr(0x100F)
            })
        );
        assert_eq!(
            app_state.block_range(Addr(0x100F)),
            Some(AddrSpan {
                start: Addr(0x1008),
                end: Addr(0x100F)
            })
        );
        assert_eq!(
            app_state.block_range(Addr(0x1010)),
            Some(AddrSpan {
                start: Addr(0x1010),
                end: Addr(0x1017)
            })
        );
        assert_eq!(
            app_state.block_range(Addr(0x1018)),
            Some(AddrSpan {
                start: Addr(0x1018),
                end: Addr(0x101F)
            })
        );
    }

    #[test]
    fn test_get_blocks_view_items_splitter_positions() {
        use super::super::app_state::BlockItem;

        let mut app_state = AppState::new();
        app_state.set_origin(Addr(0x1000));
        app_state.raw_data = vec![0x00; 10];
        app_state.block_types = vec![BlockType::DataByte; 10];

        // 1. Splitter at block start ($1000)
        app_state.splitters.insert(Location::Offset(0));
        // 2. Adjacent splitters in the middle ($1004, $1005)
        app_state.splitters.insert(Location::Offset(4));
        app_state.splitters.insert(Location::Offset(5));
        // 3. Splitter at block end ($1009)
        app_state.splitters.insert(Location::Offset(9));
        // 4. Out-of-bounds splitter outside binary ($2000)
        app_state
            .splitters
            .insert(Location::external_base(Addr(0x2000)));

        let items = app_state.blocks_view_items();
        assert_eq!(
            items,
            vec![
                BlockItem::Splitter {
                    addr: Addr(0x1000),
                    location: Location::Offset(0),
                },
                BlockItem::Block {
                    start: Addr(0x1000),
                    end: Addr(0x1003),
                    file_start: 0,
                    file_end: 3,
                    type_: BlockType::DataByte,
                    collapsed: false,
                },
                BlockItem::Splitter {
                    addr: Addr(0x1004),
                    location: Location::Offset(4),
                },
                BlockItem::Block {
                    start: Addr(0x1004),
                    end: Addr(0x1004),
                    file_start: 4,
                    file_end: 4,
                    type_: BlockType::DataByte,
                    collapsed: false,
                },
                BlockItem::Splitter {
                    addr: Addr(0x1005),
                    location: Location::Offset(5),
                },
                BlockItem::Block {
                    start: Addr(0x1005),
                    end: Addr(0x1008),
                    file_start: 5,
                    file_end: 8,
                    type_: BlockType::DataByte,
                    collapsed: false,
                },
                BlockItem::Splitter {
                    addr: Addr(0x1009),
                    location: Location::Offset(9),
                },
                BlockItem::Block {
                    start: Addr(0x1009),
                    end: Addr(0x1009),
                    file_start: 9,
                    file_end: 9,
                    type_: BlockType::DataByte,
                    collapsed: false,
                },
            ]
        );
    }

    #[test]
    fn test_get_blocks_view_items_with_scopes_and_labels() {
        use super::super::app_state::BlockItem;
        use super::super::project::Label;

        let mut app_state = AppState::new();
        app_state.set_origin(Addr(0x1000));
        app_state.raw_data = vec![0xEA; 32];
        app_state.block_types = vec![BlockType::Code; 32];

        // Scope $1008..=$100F with label "my_scope" and manual splitter at $1008
        app_state
            .annotations
            .update(Location::Offset(8), |e| e.scope = Some(0x0F));
        app_state.labels.insert(
            Location::Offset(8),
            vec![Label {
                name: "my_scope".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::UserDefined,
            }],
        );
        app_state.splitters.insert(Location::Offset(8));

        let items = app_state.blocks_view_items();
        assert_eq!(
            items,
            vec![
                BlockItem::Block {
                    start: Addr(0x1000),
                    end: Addr(0x1007),
                    file_start: 0,
                    file_end: 7,
                    type_: BlockType::Code,
                    collapsed: false,
                },
                BlockItem::Scope {
                    start: Addr(0x1008),
                    end: Addr(0x100F),
                    file_start: 8,
                    file_end: 15,
                    name: Some("my_scope".to_string()),
                },
                BlockItem::Splitter {
                    addr: Addr(0x1008),
                    location: Location::Offset(8),
                },
                BlockItem::Block {
                    start: Addr(0x1008),
                    end: Addr(0x100F),
                    file_start: 8,
                    file_end: 15,
                    type_: BlockType::Code,
                    collapsed: false,
                },
                BlockItem::Block {
                    start: Addr(0x1010),
                    end: Addr(0x101F),
                    file_start: 16,
                    file_end: 31,
                    type_: BlockType::Code,
                    collapsed: false,
                },
            ]
        );
    }

    #[test]
    fn test_get_blocks_view_items_address_wrap_around() {
        let mut app_state = AppState::new();
        app_state.set_origin(Addr(0xFFFE));
        app_state.raw_data = vec![0xEA; 4];
        app_state.block_types = vec![BlockType::Code; 4];
        app_state.splitters.insert(Location::Offset(1));
        app_state
            .annotations
            .update(Location::Offset(0), |e| e.scope = Some(1));

        let items = app_state.blocks_view_items();
        assert!(!items.is_empty());
    }

    #[test]
    fn test_get_blocks_view_items_full_64k_boundary() {
        use super::super::app_state::BlockItem;

        let mut app_state = AppState::new();
        app_state.set_origin(Addr(0x0000));
        app_state.raw_data = vec![0xEA; 65536];
        app_state.block_types = vec![BlockType::Code; 65536];
        app_state.splitters.insert(Location::Offset(0x0000));
        app_state.splitters.insert(Location::Offset(0x8000));
        app_state.splitters.insert(Location::Offset(0xFFFF));
        app_state
            .annotations
            .update(Location::Offset(0xC000), |e| e.scope = Some(0xFFFF));

        let items = app_state.blocks_view_items();
        assert!(items.contains(&BlockItem::Splitter {
            addr: Addr(0x0000),
            location: Location::Offset(0x0000),
        }));
        assert!(items.contains(&BlockItem::Splitter {
            addr: Addr(0x8000),
            location: Location::Offset(0x8000),
        }));
        assert!(items.contains(&BlockItem::Splitter {
            addr: Addr(0xFFFF),
            location: Location::Offset(0xFFFF),
        }));
        assert!(items.contains(&BlockItem::Scope {
            start: Addr(0xC000),
            end: Addr(0xFFFF),
            file_start: 0xC000,
            file_end: 0xFFFF,
            name: None,
        }));
    }

    #[test]
    fn test_performance_64k_blocks_view_and_block_range_with_2000_annotations() {
        let mut app_state = AppState::new();
        app_state.set_origin(Addr(0x0000));
        app_state.raw_data = vec![0xEA; 65536];
        app_state.block_types = vec![BlockType::Code; 65536];

        // Populate 2,000 system comments across the 64 KB address space
        for i in 0..2000u16 {
            let off = usize::from(i.wrapping_mul(31));
            app_state.annotations.update(Location::Offset(off), |e| {
                e.system_comment = Some(format!("sys_{i}"));
            });
        }

        // Populate 10 user scopes and 10 manual splitters
        for i in 0..10usize {
            let start = 0x1000 + i * 0x0400;
            let end = start + 0x00FF;
            app_state
                .annotations
                .update(Location::Offset(start), |e| e.scope = Some(end));
            app_state
                .splitters
                .insert(Location::Offset(0x2000 + i * 0x0400));
        }

        // Populate 5 unsorted collapsed blocks
        app_state.collapsed_blocks = vec![
            (50000, 50100),
            (10000, 10200),
            (30000, 30050),
            (100, 200),
            (40000, 40500),
        ];

        let start_time = Instant::now();
        for _ in 0..10 {
            let items = app_state.blocks_view_items();
            assert!(!items.is_empty());
            let range = app_state.block_range(Addr(0x8000));
            assert!(range.is_some());
        }
        let elapsed = start_time.elapsed();
        assert!(
            elapsed.as_millis() < 200,
            "10x blocks_view_items + 10x block_range on 64KB with 2000 annotations took {elapsed:?} (expected < 200ms)"
        );
    }

    #[test]
    fn test_get_external_label_definitions_with_formatter_all_assemblers() {
        use super::super::project::Label;
        use crate::disassembler::Disassembler;

        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        state.raw_data = vec![0xEA, 0xEA];
        state.block_types = vec![BlockType::Code, BlockType::ExternalFile];
        state.settings.assembler = Assembler::Tass64;
        state.settings.max_xref_count = 5;

        let loc_0002 = Location::external_base(Addr(0x0002));
        let loc_d020 = Location::external_base(Addr(0xD020));
        let loc_1001 = Location::Offset(1);

        // External ZP label ($0002 -> zpf_02)
        state.labels.insert(
            loc_0002,
            vec![Label {
                name: "zpf_02".to_string(),
                kind: LabelKind::Auto,
                label_type: LabelType::ZeroPageField,
            }],
        );
        // External 16-bit label ($D020 -> f_d020)
        state.labels.insert(
            loc_d020,
            vec![Label {
                name: "f_d020".to_string(),
                kind: LabelKind::Auto,
                label_type: LabelType::Field,
            }],
        );
        // ExternalFile label ($1001 -> ext_data)
        state.labels.insert(
            loc_1001,
            vec![Label {
                name: "ext_data".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::UserDefined,
            }],
        );

        state.annotations.update(loc_0002, |e| {
            e.user_side_comment = Some("ZP temp".to_string());
        });
        state
            .cross_refs
            .insert(loc_0002, vec![XRef::new(Addr(0x2000), XRefKind::Read)]);

        for assembler in [
            Assembler::Tass64,
            Assembler::Acme,
            Assembler::Ca65,
            Assembler::Kick,
        ] {
            let formatter = Disassembler::create_formatter(assembler);
            let lines = state.external_label_definitions_with_formatter(
                ExternalXRefs::Include,
                formatter.as_ref(),
            );

            if assembler == Assembler::Kick {
                assert!(lines.iter().any(|l| l.mnemonic == "// EXTERNAL LABELS"));
                let zp_line = lines
                    .iter()
                    .find(|l| l.external_label_address == Some(Addr(0x0002)))
                    .expect("external zero-page equate line for $0002 should exist");
                assert_eq!(zp_line.mnemonic, ".const zpf_02 = $02");
                assert_eq!(zp_line.comment, "ZP temp // x-ref: $2000");
                let ext_line = lines
                    .iter()
                    .find(|l| l.external_label_address == Some(Addr(0x1001)))
                    .expect("external equate line for $1001 should exist");
                assert_eq!(ext_line.mnemonic, ".const ext_data = $1001");
            } else {
                assert!(lines.iter().any(|l| l.mnemonic == "; EXTERNAL LABELS"));
                let zp_line = lines
                    .iter()
                    .find(|l| l.external_label_address == Some(Addr(0x0002)))
                    .expect("external zero-page equate line for $0002 should exist");
                assert_eq!(zp_line.mnemonic, "zpf_02 = $02");
                assert_eq!(zp_line.comment, "ZP temp ; x-ref: $2000");
            }
        }

        assert_eq!(state.settings.assembler, Assembler::Tass64);
        let tass_formatter = Disassembler::create_formatter(Assembler::Tass64);
        assert_eq!(
            state.external_label_definitions(ExternalXRefs::Include),
            state.external_label_definitions_with_formatter(
                ExternalXRefs::Include,
                tass_formatter.as_ref()
            )
        );
    }

    #[test]
    fn test_get_enum_definition_lines_with_formatter_all_assemblers() {
        use crate::disassembler::Disassembler;
        use std::collections::BTreeMap;

        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        state.raw_data = vec![0xA9, 0x00];
        state.block_types = vec![BlockType::Code; 2];
        state.settings.assembler = Assembler::Tass64;

        let mut variants = BTreeMap::new();
        variants.insert(0, "BLACK".to_string());
        variants.insert(1, "WHITE".to_string());
        state.enums.insert(
            "Colors".to_string(),
            EnumDefinition {
                name: "Colors".to_string(),
                description: None,
                variants,
                source_file: None,
            },
        );
        state.annotations.update(Location::Offset(0), |e| {
            e.enum_usage = Some("Colors".to_string());
        });

        for assembler in [
            Assembler::Tass64,
            Assembler::Acme,
            Assembler::Ca65,
            Assembler::Kick,
        ] {
            let formatter = Disassembler::create_formatter(assembler);
            let lines = state.enum_definition_lines_with_formatter(formatter.as_ref());
            let mnemonics: Vec<&str> = lines.iter().map(|l| l.mnemonic.as_str()).collect();

            match assembler {
                Assembler::Tass64 => {
                    assert!(mnemonics.contains(&"; ENUMS"));
                    assert!(mnemonics.contains(&"Colors .block"));
                    assert!(mnemonics.contains(&"    BLACK = $00"));
                    assert!(mnemonics.contains(&".bend"));
                }
                Assembler::Acme => {
                    assert!(mnemonics.contains(&"; ENUMS"));
                    assert!(mnemonics.contains(&"Colors_BLACK = $00"));
                }
                Assembler::Ca65 => {
                    assert!(mnemonics.contains(&"; ENUMS"));
                    assert!(mnemonics.contains(&".enum Colors"));
                    assert!(mnemonics.contains(&"    BLACK = $00"));
                    assert!(mnemonics.contains(&".endenum"));
                }
                Assembler::Kick => {
                    assert!(mnemonics.contains(&"// ENUMS"));
                    assert!(mnemonics.contains(&".namespace Colors {"));
                    assert!(mnemonics.contains(&"    .label BLACK = $00"));
                    assert!(mnemonics.contains(&"}"));
                }
            }
        }

        assert_eq!(state.settings.assembler, Assembler::Tass64);
        let tass_formatter = Disassembler::create_formatter(Assembler::Tass64);
        assert_eq!(
            state.enum_definition_lines(),
            state.enum_definition_lines_with_formatter(tass_formatter.as_ref())
        );
    }

    #[test]
    fn test_external_label_definitions_suppresses_tier2_address_offset_and_updates_legend() {
        use crate::state::{Label, LabelKind, OffsetRadix, SymbolicOffset, SymbolicOffsetBase};

        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        // $1000..=$1FFF Code, $2000..=$2003 ExternalFile (total 0x1004 bytes)
        state.raw_data = vec![0xEA; 0x1004];
        let mut block_types = vec![BlockType::Code; 0x1000];
        block_types.extend(vec![BlockType::ExternalFile; 4]);
        state.block_types = block_types;

        let loc_00fb = Location::external_base(Addr(0x00FB));
        let loc_00fc = Location::external_base(Addr(0x00FC));
        let loc_00fe = Location::external_base(Addr(0x00FE));
        let loc_2000 = Location::Offset(0x1000);
        let loc_2001 = Location::Offset(0x1001);

        // External labels at $00FB ("zp_ptr") and $00FC ("zpa_FC")
        state.labels.insert(
            loc_00fb,
            vec![Label {
                name: "zp_ptr".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::UserDefined,
            }],
        );
        state.labels.insert(
            loc_00fc,
            vec![Label {
                name: "zpa_FC".to_string(),
                kind: LabelKind::Auto,
                label_type: LabelType::ZeroPageAbsoluteAddress,
            }],
        );

        // ExternalFile labels at $2000 ("music_init") and $2001 ("music_field")
        state.labels.insert(
            loc_2000,
            vec![Label {
                name: "music_init".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::UserDefined,
            }],
        );
        state.labels.insert(
            loc_2001,
            vec![Label {
                name: "music_field".to_string(),
                kind: LabelKind::Auto,
                label_type: LabelType::Field,
            }],
        );

        // Apply Tier 2 address_offset to $00FC and $2001 WITHOUT re-running analyze
        state.annotations.update(loc_00fc, |e| {
            e.address_offset = Some(SymbolicOffset {
                base: SymbolicOffsetBase::Location(loc_00fb),
                offset: 1,
                radix: OffsetRadix::Decimal,
            });
        });
        state.annotations.update(loc_2001, |e| {
            e.address_offset = Some(SymbolicOffset {
                base: SymbolicOffsetBase::Location(loc_2000),
                offset: 1,
                radix: OffsetRadix::Decimal,
            });
        });

        let defs = state.external_label_definitions(ExternalXRefs::Include);
        let mnemonics: Vec<&str> = defs.iter().map(|l| l.mnemonic.as_str()).collect();

        assert!(
            mnemonics.iter().any(|m| m.starts_with("zp_ptr = $fb")),
            "zp_ptr equate must remain: {mnemonics:?}"
        );
        assert!(
            mnemonics
                .iter()
                .any(|m| m.starts_with("music_init = $2000")),
            "music_init equate must remain: {mnemonics:?}"
        );
        assert!(
            !mnemonics.iter().any(|m| m.contains("zpa_FC")),
            "zpa_FC must be suppressed by Tier 2 address_offset: {mnemonics:?}"
        );
        assert!(
            !mnemonics.iter().any(|m| m.contains("music_field")),
            "music_field must be suppressed by Tier 2 address_offset: {mnemonics:?}"
        );
        assert!(
            !mnemonics
                .iter()
                .any(|m| m.contains("zpa_ = Zero Page Absolute Address")),
            "zpa_ legend entry must be omitted when $00FC is suppressed: {mnemonics:?}"
        );

        state.labels.insert(
            loc_00fe,
            vec![Label {
                name: "explicit_fe".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::UserDefined,
            }],
        );
        state.annotations.update(loc_00fe, |e| {
            e.address_offset = Some(SymbolicOffset {
                base: SymbolicOffsetBase::Location(loc_00fb),
                offset: 3,
                radix: OffsetRadix::Decimal,
            });
        });
        let defs_with_user = state.external_label_definitions(ExternalXRefs::Include);
        assert!(
            defs_with_user
                .iter()
                .any(|l| l.mnemonic.starts_with("explicit_fe = $fe")),
            "Explicit User label must beat Tier 2 address_offset in preamble equates"
        );
    }

    #[test]
    fn test_blocks_hard_boundaries_and_offset_splitters() {
        use super::super::address_map::{AddressMap, AddressRegion, RegionId, RegionKind};
        use super::super::app_state::BlockItem;
        use super::super::types::BlockItemTarget;

        let mut state = AppState::new();
        // Base [0, 4) @ $0801: LoHiAddress ($1001, $1002 -> lo=[01,02], hi=[10,10])
        // R1 [4, 8) @ $0334: LoHiAddress ($0401, $0402 -> lo=[01,02], hi=[04,04])
        // R2 [8, 12) @ $0334: Code
        // R3 [12, 16) NonAddressable: DataByte
        state.raw_data = vec![
            0x01, 0x02, 0x10, 0x10, // Base [0, 4)
            0x01, 0x02, 0x04, 0x04, // R1 [4, 8)
            0xEA, 0xEA, 0xEA, 0x60, // R2 [8, 12)
            0xAA, 0xBB, 0xCC, 0xDD, // R3 [12, 16)
        ];
        state.block_types = vec![
            BlockType::LoHiAddress,
            BlockType::LoHiAddress,
            BlockType::LoHiAddress,
            BlockType::LoHiAddress,
            BlockType::LoHiAddress,
            BlockType::LoHiAddress,
            BlockType::LoHiAddress,
            BlockType::LoHiAddress,
            BlockType::Code,
            BlockType::Code,
            BlockType::Code,
            BlockType::Code,
            BlockType::DataByte,
            BlockType::DataByte,
            BlockType::DataByte,
            BlockType::DataByte,
        ];
        let r1 = AddressRegion {
            id: RegionId(1),
            file_start: 4,
            file_end: 8,
            kind: RegionKind::Relocated {
                runtime_origin: Addr(0x0334),
            },
            name: Some("R1".to_string()),
            pre_label: None,
            disallow_inward: false,
            disallow_outward: false,
        };
        let r2 = AddressRegion {
            id: RegionId(2),
            file_start: 8,
            file_end: 12,
            kind: RegionKind::Relocated {
                runtime_origin: Addr(0x0334),
            },
            name: Some("R2".to_string()),
            pre_label: None,
            disallow_inward: false,
            disallow_outward: false,
        };
        let r3 = AddressRegion {
            id: RegionId(3),
            file_start: 12,
            file_end: 16,
            kind: RegionKind::NonAddressable,
            name: Some("NA".to_string()),
            pre_label: None,
            disallow_inward: false,
            disallow_outward: false,
        };
        state.address_map =
            AddressMap::try_new(Addr(0x0801), vec![r1.clone(), r2.clone(), r3.clone()], 16)
                .expect("valid address map");

        // 1. block_range_at_offset stops at region boundaries even when block_types match
        assert_eq!(
            state.block_range_at_offset(0),
            Some(OffsetSpan { start: 0, end: 3 })
        );
        assert_eq!(
            state.block_range_at_offset(4),
            Some(OffsetSpan { start: 4, end: 7 })
        );
        assert_eq!(
            state.block_range_at_offset(8),
            Some(OffsetSpan { start: 8, end: 11 })
        );
        assert_eq!(
            state.block_range_at_offset(12),
            Some(OffsetSpan { start: 12, end: 15 })
        );

        // 2. split_table_subblock_bounds & split_table_pair_at_address never merge Base and R1
        assert_eq!(
            state.split_table_subblock_bounds(0, BlockType::LoHiAddress),
            (0, 4)
        );
        assert_eq!(
            state.split_table_subblock_bounds(4, BlockType::LoHiAddress),
            (4, 4)
        );
        assert_eq!(
            state.split_table_pair_at_address(Addr(0x0801)),
            Some(SplitTablePair {
                first_off: 0,
                second_off: 2,
                first_addr: Addr(0x0801),
                second_addr: Addr(0x0803),
                raw_target: Addr(0x1001),
            })
        );
        assert_eq!(
            state.split_table_pair_at_offset(4),
            Some(SplitTablePair {
                first_off: 4,
                second_off: 6,
                first_addr: Addr(0x0334),
                second_addr: Addr(0x0336),
                raw_target: Addr(0x0401),
            })
        );

        // 3. effective_targets_with_pair_in_range & offset_range keep Base and R1 separate and skip NA
        let targets = state.effective_targets_with_pair_in_offset_range(0, 15);
        assert_eq!(targets.len(), 4);
        assert_eq!(targets[0].site_location, Location::Offset(0));
        assert_eq!(targets[0].raw_target, Addr(0x1001));
        assert_eq!(targets[1].site_location, Location::Offset(1));
        assert_eq!(targets[1].raw_target, Addr(0x1002));
        assert_eq!(targets[2].site_location, Location::Offset(4));
        assert_eq!(targets[2].raw_target, Addr(0x0401));
        assert_eq!(targets[3].site_location, Location::Offset(5));
        assert_eq!(targets[3].raw_target, Addr(0x0402));

        let base_targets = state.effective_targets_with_pair_in_range(Addr(0x0801), Addr(0x0804));
        assert_eq!(base_targets.len(), 2);
        assert_eq!(base_targets[0].raw_target, Addr(0x1001));
        assert_eq!(base_targets[1].raw_target, Addr(0x1002));

        // 4. blocks_view_items splits across region boundaries and emits BlockItem::RegionHeader
        state.splitters.insert(Location::Offset(9));
        let items = state.blocks_view_items();
        assert_eq!(
            items,
            vec![
                BlockItem::Block {
                    start: Addr(0x0801),
                    end: Addr(0x0804),
                    file_start: 0,
                    file_end: 3,
                    type_: BlockType::LoHiAddress,
                    collapsed: false,
                },
                BlockItem::RegionHeader(r1),
                BlockItem::Block {
                    start: Addr(0x0334),
                    end: Addr(0x0337),
                    file_start: 4,
                    file_end: 7,
                    type_: BlockType::LoHiAddress,
                    collapsed: false,
                },
                BlockItem::RegionHeader(r2),
                BlockItem::Block {
                    start: Addr(0x0334),
                    end: Addr(0x0334),
                    file_start: 8,
                    file_end: 8,
                    type_: BlockType::Code,
                    collapsed: false,
                },
                BlockItem::Splitter {
                    addr: Addr(0x0335),
                    location: Location::Offset(9),
                },
                BlockItem::Block {
                    start: Addr(0x0335),
                    end: Addr(0x0337),
                    file_start: 9,
                    file_end: 11,
                    type_: BlockType::Code,
                    collapsed: false,
                },
                BlockItem::RegionHeader(r3),
                BlockItem::Block {
                    start: Addr(0x080D),
                    end: Addr(0x0810),
                    file_start: 12,
                    file_end: 15,
                    type_: BlockType::DataByte,
                    collapsed: false,
                },
            ]
        );
        assert_eq!(
            AppState::find_block_index_for_offset(&items, 9, BlockItemTarget::Splitter),
            Some(5)
        );

        // 5. set_block_type_region via byte offsets works on Base Space lines without crossing into R1
        state.disassemble();
        let line_idx = state
            .disassembly
            .iter()
            .position(|l| l.address == Addr(0x0801) && !l.bytes.is_empty())
            .expect("Base Space line at $0801");
        assert!(
            state
                .set_block_type_region(BlockType::DataByte, Some(line_idx), line_idx + 1)
                .is_some()
        );
        assert_eq!(
            &state.block_types[0..4],
            &[BlockType::DataByte; 4],
            "set_block_type_region should update Base Space bytes via byte offsets"
        );
        assert_eq!(
            &state.block_types[4..8],
            &[BlockType::LoHiAddress; 4],
            "R1 LoHiAddress block must remain untouched across region boundary"
        );
    }
}
