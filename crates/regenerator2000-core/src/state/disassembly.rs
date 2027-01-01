//! Disassembly pass execution, control-flow arrow caching, address-to-line index lookup,
//! and operand jump-target resolution.

use super::address_map::{ExternalSpace, Location, RegionId, ResolutionTarget, TargetSpace};
use super::app_state::AppState;
use super::types::{
    Addr, BlockType, CachedArrow, ExternalXRefs, ImmediateFormat, OffsetAddressing,
    OffsetParentheses, OperandJumpTarget,
};
use crate::cpu::AddressingMode;
use crate::disassembler::context::DisassemblyContext;
use crate::disassembler::formatter::Formatter;
use crate::disassembler::symbols::{
    SymbolicOutcome, apply_local_prefix, resolve_effective_symbolic_offset, resolve_label,
    resolve_target_symbol, resolve_target_symbolic_outcome,
};
use crate::disassembler::{Disassembler, DisassemblyLine, DisassemblyLineKind};
use crate::navigation::{self, JumpTargetIndex};
use std::collections::{BTreeMap, BTreeSet};

impl AppState {
    /// Disassembles [`AppState::raw_data`] into [`AppState::disassembly`] and updates [`AppState::cached_arrows`].
    pub fn disassemble(&mut self) {
        let ctx = DisassemblyContext {
            data: &self.raw_data,
            block_types: &self.block_types,
            labels: &self.labels,
            address_map: &self.address_map,
            settings: &self.settings,
            annotations: &self.annotations,
            cross_refs: &self.cross_refs,
            collapsed_blocks: &self.collapsed_blocks,
            splitters: &self.splitters,
            scope_ends: self.annotations.scope_ends_set(),
            enums: &self.enums,
            user_global_enums: &self.user_global_enums,
            builtin_enums: &self.builtin_enums,
        };
        let mut lines = self.disassembler.disassemble_ctx(&ctx);

        // Add external label definitions at the top if enabled
        if self.settings.all_labels {
            let enum_lines = self.enum_definition_lines();
            let external_lines = self.external_label_definitions(ExternalXRefs::Include);
            // Prepend enums, then external lines (so external lines appear first)
            lines.splice(0..0, enum_lines);
            lines.splice(0..0, external_lines);
        }

        self.disassembly = lines;
        self.compute_cached_arrows();
    }

    /// Recomputes [`AppState::cached_arrows`] for all in-range control-flow instructions in [`AppState::disassembly`].
    pub fn compute_cached_arrows(&mut self) {
        let mut arrows = Vec::new();

        if self.disassembly.is_empty() {
            self.cached_arrows = arrows;
            return;
        }

        // Build a temporary index for in-binary disassembly body lines keyed by `file_offset`.
        // Skip external equate headers and preamble/region/scope synthetic rows so arrows never target them.
        let mut offset_to_idx = BTreeMap::new();
        for (i, line) in self.disassembly.iter().enumerate() {
            let Some(off) = line.file_offset else {
                continue;
            };
            if line.external_label_address.is_some()
                || matches!(
                    line.kind,
                    DisassemblyLineKind::RegionStart(_)
                        | DisassemblyLineKind::RegionEnd(_)
                        | DisassemblyLineKind::PreLabel(_)
                        | DisassemblyLineKind::HeaderComment
                        | DisassemblyLineKind::ExternalEquate(_)
                )
            {
                continue;
            }
            if !line.bytes.is_empty() || line.is_collapsed {
                offset_to_idx.insert(off, i);
            } else if line.label.is_some() {
                offset_to_idx.entry(off).or_insert(i);
            }
        }

        for (src_idx, line) in self.disassembly.iter().enumerate() {
            if let Some(target_addr) = line.target_address {
                let should_draw = if let Some(opcode) = &line.opcode {
                    opcode.is_flow_control_with_target()
                } else {
                    line.mnemonic.eq_ignore_ascii_case("JMP") && line.operand.contains('(')
                };

                if !should_draw {
                    continue;
                }

                let from_offset = line.file_offset;
                let pinned = from_offset
                    .and_then(|off| self.annotations.get(Location::Offset(off)))
                    .and_then(|e| e.target_region);
                let target_off = match self.address_map.resolve_target(
                    from_offset,
                    target_addr,
                    pinned,
                    self.raw_data.len(),
                ) {
                    ResolutionTarget::Location(Location::Offset(off)) => off,
                    ResolutionTarget::Location(
                        Location::External { .. } | Location::PreLabel(_),
                    )
                    | ResolutionTarget::Ambiguous(_) => continue,
                };

                let mut dst_idx_opt = offset_to_idx.get(&target_off).copied();

                if dst_idx_opt.is_none()
                    && let Some((&base_off, &base_idx)) =
                        offset_to_idx.range(..=target_off).next_back()
                {
                    let base_line = &self.disassembly[base_idx];
                    let span_len = if base_line.is_collapsed {
                        self.collapsed_blocks
                            .iter()
                            .find(|&&(s, _)| s == base_off)
                            .map_or(0, |&(s, e)| {
                                let span_end = self.address_map.span_end_at(s, self.raw_data.len());
                                let clamped_end = e.min(span_end.saturating_sub(1)).max(s);
                                clamped_end.saturating_sub(s) + 1
                            })
                    } else {
                        base_line.bytes.len()
                    };
                    if span_len > 0 && target_off >= base_off && target_off < base_off + span_len {
                        dst_idx_opt = Some(base_idx);
                    }
                }

                if let Some(dst_idx) = dst_idx_opt {
                    arrows.push(CachedArrow {
                        start: src_idx,
                        end: dst_idx,
                        target_addr: Some(target_addr),
                        target_offset: Some(target_off),
                    });
                }
            }
        }
        self.cached_arrows = arrows;
    }

    /// Returns the index of the [`DisassemblyLine`] whose byte span or collapsed range contains
    /// file byte `offset`.
    #[must_use]
    pub fn line_index_containing_offset(&self, offset: usize) -> Option<usize> {
        for &(start_idx, end_idx) in &self.collapsed_blocks {
            let span_end = self.address_map.span_end_at(start_idx, self.raw_data.len());
            let clamped_end = end_idx.min(span_end.saturating_sub(1)).max(start_idx);
            if (start_idx..=clamped_end).contains(&offset)
                && let Some(idx) = self
                    .disassembly
                    .iter()
                    .position(|line| line.is_collapsed && line.file_offset == Some(start_idx))
            {
                return Some(idx);
            }
        }

        if let Some(idx) = self.disassembly.iter().position(|line| {
            line.file_offset.is_some_and(|off| {
                !line.bytes.is_empty() && offset >= off && offset < off + line.bytes.len()
            })
        }) {
            return Some(idx);
        }

        if let Some(idx) = self
            .disassembly
            .iter()
            .position(|line| line.is_collapsed && line.file_offset == Some(offset))
        {
            return Some(idx);
        }

        self.disassembly
            .iter()
            .position(|line| line.file_offset == Some(offset))
    }

    /// Returns the index of the [`DisassemblyLine`] best matching `location`.
    #[must_use]
    pub fn line_index_for_location(&self, location: Location) -> Option<usize> {
        match location {
            Location::Offset(off) => self
                .line_index_containing_offset(off)
                .or_else(|| {
                    self.disassembly
                        .iter()
                        .position(|line| line.file_offset.is_some_and(|f| f >= off))
                })
                .or_else(|| {
                    // Support synthetic unit-test `DisassemblyLine` rows without `file_offset`.
                    self.disassembly
                        .iter()
                        .any(|line| !line.bytes.is_empty() && line.file_offset.is_none())
                        .then(|| {
                            self.address_map.offset_to_addr(off).and_then(|addr| {
                                self.line_index_containing_address(addr)
                                    .or_else(|| self.line_index_for_address(addr))
                            })
                        })
                        .flatten()
                }),
            Location::External { addr, space } => {
                self.disassembly
                    .iter()
                    .position(|line| {
                        line.external_label_address == Some(addr)
                            && match space {
                                ExternalSpace::Base => line.region_id.is_none(),
                                ExternalSpace::Isolated(rid) => line.region_id == Some(rid),
                            }
                    })
                    .or_else(|| {
                        (space == ExternalSpace::Base
                            && (self.raw_data.is_empty()
                                || self.disassembly.iter().any(|line| {
                                    !line.bytes.is_empty() && line.file_offset.is_none()
                                })))
                        .then(|| self.line_index_containing_address(addr))
                        .flatten()
                    })
            }
            Location::PreLabel(rid) => self.line_index_for_pre_label(rid),
        }
    }

    /// Returns the index of the [`DisassemblyLine`] representing `PreLabel` for `region_id`,
    /// falling back to its `RegionStart` banner if no separate `PreLabel` row exists.
    #[must_use]
    pub fn line_index_for_pre_label(&self, region_id: RegionId) -> Option<usize> {
        self.disassembly
            .iter()
            .position(|line| line.kind == DisassemblyLineKind::PreLabel(region_id))
            .or_else(|| {
                self.disassembly
                    .iter()
                    .position(|line| line.kind == DisassemblyLineKind::RegionStart(region_id))
            })
    }

    /// Returns `true` when `line` is an in-binary addressable body row (excluding external
    /// equates, non-addressable regions, region/pre-label chrome, enum definitions, and blanks).
    #[must_use]
    fn is_addressable_body_line(&self, line: &DisassemblyLine) -> bool {
        line.external_label_address.is_none()
            && !self.is_line_non_addressable(line)
            && !matches!(
                line.kind,
                DisassemblyLineKind::RegionStart(_)
                    | DisassemblyLineKind::RegionEnd(_)
                    | DisassemblyLineKind::PreLabel(_)
                    | DisassemblyLineKind::HeaderComment
                    | DisassemblyLineKind::EnumDefinition
                    | DisassemblyLineKind::ScopeVariable(_)
                    | DisassemblyLineKind::Blank
            )
    }

    /// Returns the index of the [`DisassemblyLine`] best matching `address`.
    ///
    /// Prioritizes content lines with bytes over label-only or external equate header lines.
    #[must_use]
    pub fn line_index_for_address(&self, address: Addr) -> Option<usize> {
        // First pass: exact match on an in-binary content line with non-empty bytes.
        if let Some(idx) = self.disassembly.iter().position(|line| {
            self.is_addressable_body_line(line) && line.address == address && !line.bytes.is_empty()
        }) {
            return Some(idx);
        }

        // Second pass: exact match on a zero-byte in-binary body line (such as a collapsed block or splitter).
        let is_ext = self
            .address_map
            .all_offset_candidates_for_addr(address, self.raw_data.len())
            .is_empty();
        if !is_ext
            && let Some(idx) = self
                .disassembly
                .iter()
                .position(|line| self.is_addressable_body_line(line) && line.address == address)
        {
            return Some(idx);
        }

        // Third pass: external label equate in the preamble.
        if let Some(idx) = self
            .disassembly
            .iter()
            .position(|line| line.external_label_address == Some(address))
        {
            return Some(idx);
        }

        // Fourth pass: first in-binary content line (non-empty bytes) with `address >= target`.
        if let Some(idx) = self.disassembly.iter().position(|line| {
            self.is_addressable_body_line(line) && !line.bytes.is_empty() && line.address >= address
        }) {
            return Some(idx);
        }

        // Last resort: any addressable line with `address >= target`.
        self.disassembly
            .iter()
            .position(|line| self.is_addressable_body_line(line) && line.address >= address)
    }

    /// Returns the index of the [`DisassemblyLine`] whose byte span or collapsed range contains `address`.
    ///
    /// Prioritizes collapsed ranges and byte-bearing spans ahead of zero-byte lines.
    /// It ignores unlabelled `$0000` preamble rows (`; EXTERNAL LABELS`, `; ENUMS`, blank
    /// separators) and [`RegionKind::NonAddressable`](super::address_map::RegionKind::NonAddressable) rows so `$0000` lookups hit only
    /// addressable body or equate rows.
    #[must_use]
    pub fn line_index_containing_address(&self, address: Addr) -> Option<usize> {
        let is_ext = self
            .address_map
            .all_offset_candidates_for_addr(address, self.raw_data.len())
            .is_empty();

        if !is_ext {
            for &(start_idx, end_idx) in &self.collapsed_blocks {
                let span_end = self.address_map.span_end_at(start_idx, self.raw_data.len());
                let clamped_end = end_idx.min(span_end.saturating_sub(1)).max(start_idx);
                if let (Some(start_addr), Some(end_addr)) = (
                    self.address_map.offset_to_addr(start_idx),
                    self.address_map.offset_to_addr(clamped_end),
                ) && navigation::address_in_inclusive_span(address, start_addr, end_addr)
                    && let Some(idx) = self
                        .disassembly
                        .iter()
                        .position(|line| line.is_collapsed && line.file_offset == Some(start_idx))
                {
                    return Some(idx);
                }
            }
        }

        // Match byte-bearing body rows before zero-byte rows so `$0000` preamble headers never shadow real spans.
        if let Some(idx) = self.disassembly.iter().position(|line| {
            self.is_addressable_body_line(line)
                && !line.bytes.is_empty()
                && navigation::address_in_byte_span(address, line.address, line.bytes.len())
        }) {
            return Some(idx);
        }

        if is_ext {
            return self
                .disassembly
                .iter()
                .position(|line| line.external_label_address == Some(address));
        }

        // Collapsed summary rows emit `bytes: []`; match them before non-collapsed zero-byte headers.
        if let Some(idx) = self.disassembly.iter().position(|line| {
            self.is_addressable_body_line(line) && line.is_collapsed && line.address == address
        }) {
            return Some(idx);
        }

        self.disassembly.iter().position(|line| {
            self.is_addressable_body_line(line)
                && !line.is_collapsed
                && line.bytes.is_empty()
                // Isolate `$0000` preamble banners and blank separators (which carry no splitter or label).
                && (address != Addr::ZERO || line.is_splitter() || line.label.is_some())
                && line.address == address
        })
    }

    /// Resolves all navigable [`OperandJumpTarget`] destinations referenced by `line` left to right.
    ///
    /// Supports [`BlockType::Code`] instructions (`Relative`, `Absolute*`, `Indirect*`, `ZeroPage*`,
    /// and `<`/`>` immediate selectors), plus external equates (`ExternalFile` or Tier 2
    /// [`SymbolicOffset`](super::types::SymbolicOffset)). It also supports `.word`
    /// [`BlockType::Address`] tables and split [`BlockType::LoHiAddress`] /
    /// [`BlockType::HiLoAddress`] tables. Active symbolic offsets redirect targets to `sym.base`.
    ///
    /// Multi-entry lines preserve left-to-right operand order and expand ambiguous overlay targets
    /// into separate disambiguation choices. Collapsed rows, non-addressable rows, non-navigable
    /// data directives, odd trailing orphan bytes, and unmapped external equates return an empty `Vec`.
    #[must_use]
    pub fn resolve_disassembly_jump_targets(
        &self,
        line: &DisassemblyLine,
    ) -> Vec<OperandJumpTarget> {
        if line.is_collapsed || self.is_line_non_addressable(line) {
            return Vec::new();
        }

        if line.opcode.is_some() {
            return self.resolve_code_jump_targets(line);
        }

        if line.external_label_address.is_some() {
            return self.resolve_external_equate_jump_targets(line);
        }

        if line.bytes.is_empty() {
            return Vec::new();
        }

        let Some(pc) = line.file_offset else {
            return Vec::new();
        };
        if self.address_map.offset_to_addr(pc).is_none() {
            return Vec::new();
        }

        match self.block_types.get(pc) {
            Some(BlockType::Address) => self.resolve_word_table_jump_targets(line, pc),
            Some(BlockType::LoHiAddress) => self.resolve_split_table_jump_targets(line, pc, true),
            Some(BlockType::HiLoAddress) => self.resolve_split_table_jump_targets(line, pc, false),
            _ => Vec::new(),
        }
    }

    /// Formats a short region tag (`"Base"`, `"R1"`, `"R1: stub"`) for disambiguating overlay targets.
    #[must_use]
    fn format_target_space_tag(&self, space: TargetSpace) -> String {
        match space {
            TargetSpace::Base => "Base".to_string(),
            TargetSpace::Region(rid) => match self
                .address_map
                .region_by_id(rid)
                .and_then(|r| r.name.as_deref())
                .filter(|name| !name.is_empty())
            {
                Some(name) => format!("R{}: {name}", rid.0),
                None => format!("R{}", rid.0),
            },
        }
    }

    /// Resolves `(space, target_addr)` into its concrete [`Location`] when in binary storage.
    #[must_use]
    fn space_target_location(&self, space: TargetSpace, target_addr: Addr) -> Option<Location> {
        match space {
            TargetSpace::Base => self
                .address_map
                .base_addr_to_offset(target_addr, self.raw_data.len())
                .map(Location::Offset),
            TargetSpace::Region(rid) => self
                .address_map
                .region_by_id(rid)
                .and_then(|r| r.addr_to_offset(target_addr))
                .map(Location::Offset),
        }
    }

    /// Expands `target_addr` (resolved from `site_loc`) into one or more [`OperandJumpTarget`]s.
    #[must_use]
    fn expand_target_candidates(
        &self,
        site_loc: Option<Location>,
        target_addr: Addr,
        operand_expr: String,
        preview_index: Option<&JumpTargetIndex>,
    ) -> Vec<OperandJumpTarget> {
        let pinned = site_loc
            .and_then(|l| self.annotations.get(l))
            .and_then(|e| e.target_region);
        match self.address_map.resolve_target(
            site_loc.and_then(Location::offset),
            target_addr,
            pinned,
            self.raw_data.len(),
        ) {
            ResolutionTarget::Location(loc) => {
                let preview =
                    self.build_target_preview_at_location(loc, target_addr, preview_index);
                vec![
                    OperandJumpTarget::new(target_addr, operand_expr, preview)
                        .with_location(Some(loc)),
                ]
            }
            ResolutionTarget::Ambiguous(spaces) => {
                let mut out = Vec::with_capacity(spaces.len());
                for space in spaces {
                    let Some(loc) = self.space_target_location(space, target_addr) else {
                        continue;
                    };
                    let tag = self.format_target_space_tag(space);
                    let preview =
                        self.build_target_preview_at_location(loc, target_addr, preview_index);
                    out.push(
                        OperandJumpTarget::new(
                            target_addr,
                            format!("{operand_expr} [{tag}]"),
                            preview,
                        )
                        .with_location(Some(loc)),
                    );
                }
                if out.is_empty() {
                    let preview = self.build_target_preview_with_index(target_addr, preview_index);
                    out.push(OperandJumpTarget::new(target_addr, operand_expr, preview));
                }
                out
            }
        }
    }

    /// Resolves the single (or ambiguous overlay-expanded) jump target(s) of a [`BlockType::Code`] instruction line.
    fn resolve_code_jump_targets(&self, line: &DisassemblyLine) -> Vec<OperandJumpTarget> {
        let Some(opcode) = &line.opcode else {
            return Vec::new();
        };

        let site_loc = self.line_location(line);
        let trimmed_operand = line.operand.trim();
        let make_expr = |target: Addr| {
            if trimmed_operand.is_empty() {
                Disassembler::formatter(self.settings.assembler).format_address(target)
            } else {
                trimmed_operand.to_string()
            }
        };

        let raw_target = match opcode.mode {
            AddressingMode::Relative => {
                let Some(&offset_byte) = line.bytes.get(1) else {
                    return Vec::new();
                };
                let offset = offset_byte as i8;
                line.address.wrapping_add(2).wrapping_add(offset as u16)
            }
            AddressingMode::Immediate => {
                // Only `<label` / `>label` immediate selectors carry a navigable address.
                let Some(target) =
                    self.annotations
                        .get(site_loc)
                        .and_then(|e| e.immediate_format)
                        .and_then(|fmt| match fmt {
                            ImmediateFormat::LowByte(target)
                            | ImmediateFormat::HighByte(target) => Some(target),
                            _ => None,
                        })
                else {
                    return Vec::new();
                };
                target
            }
            AddressingMode::Absolute
            | AddressingMode::AbsoluteX
            | AddressingMode::AbsoluteY
            | AddressingMode::Indirect => {
                let (Some(&lo), Some(&hi)) = (line.bytes.get(1), line.bytes.get(2)) else {
                    return Vec::new();
                };
                Addr(u16::from_le_bytes([lo, hi]))
            }
            AddressingMode::ZeroPage
            | AddressingMode::ZeroPageX
            | AddressingMode::ZeroPageY
            | AddressingMode::IndirectX
            | AddressingMode::IndirectY => {
                let Some(&zp) = line.bytes.get(1) else {
                    return Vec::new();
                };
                Addr(u16::from(zp))
            }
            _ => return Vec::new(),
        };

        let pinned = self.annotations.get(site_loc).and_then(|e| e.target_region);
        let resolution = self.address_map.resolve_target(
            site_loc.offset(),
            raw_target,
            pinned,
            self.raw_data.len(),
        );
        let addressing = if opcode.mode.is_zero_page() {
            OffsetAddressing::ZeroPage
        } else {
            OffsetAddressing::Absolute
        };
        let current_scope_vars = Disassembler::formatter(self.settings.assembler)
            .supports_scopes()
            .then(|| {
                site_loc
                    .offset()
                    .and_then(|off| self.enclosing_scope_for_offset(off))
                    .and_then(|span| self.annotations.scope_vars(span.start))
            })
            .flatten();
        let SymbolicOutcome { sym: sym_opt, .. } = resolve_target_symbolic_outcome(
            site_loc,
            None,
            &resolution,
            raw_target,
            addressing,
            &self.labels,
            &self.annotations,
            &self.address_map,
            current_scope_vars,
        );
        if let Some(sym) = sym_opt
            && let Some(base_addr) = sym.base_addr(&self.address_map)
        {
            let base_loc = sym.base.to_location();
            let preview = self.build_target_preview_at_location(base_loc, base_addr, None);
            return vec![
                OperandJumpTarget::new(base_addr, make_expr(base_addr), preview)
                    .with_location(Some(base_loc)),
            ];
        }

        self.expand_target_candidates(Some(site_loc), raw_target, make_expr(raw_target), None)
    }

    /// Resolves a jump target from a preamble external equate row (`ExternalFile` or Tier 2 redirect).
    fn resolve_external_equate_jump_targets(
        &self,
        line: &DisassemblyLine,
    ) -> Vec<OperandJumpTarget> {
        let Some(ext_addr) = line.external_label_address else {
            return Vec::new();
        };

        let ext_loc = self.line_location(line);
        let formatter = Disassembler::formatter(self.settings.assembler);
        let trimmed_operand = line.operand.trim();
        let trimmed_mnemonic = line.mnemonic.trim();
        let make_expr = |target: Addr| {
            if !trimmed_operand.is_empty() {
                trimmed_operand.to_string()
            } else if !trimmed_mnemonic.is_empty() {
                trimmed_mnemonic.to_string()
            } else {
                let resolved = resolve_target_symbol(
                    ext_loc,
                    None,
                    &ResolutionTarget::Location(ext_loc),
                    ext_addr,
                    OffsetAddressing::Absolute,
                    &self.address_map,
                    &self.labels,
                    &self.settings,
                    &self.annotations,
                    None,
                    None,
                    None,
                    None,
                    formatter.scope_resolution_separator(),
                    formatter.local_label_prefix(),
                    OffsetParentheses::Bare,
                    |base| formatter.format_address(base),
                );
                resolved
                    .label
                    .unwrap_or_else(|| formatter.format_address(target))
            }
        };

        if let Some(sym) = resolve_effective_symbolic_offset(
            ext_loc,
            ext_loc,
            ext_addr,
            &self.labels,
            &self.annotations,
            &self.address_map,
        ) && let Some(base_addr) = sym.base_addr(&self.address_map)
        {
            let base_loc = sym.base.to_location();
            let preview = self.build_target_preview_at_location(base_loc, base_addr, None);
            return vec![
                OperandJumpTarget::new(base_addr, make_expr(base_addr), preview)
                    .with_location(Some(base_loc)),
            ];
        }

        if let Location::Offset(_) = ext_loc {
            let preview = self.build_target_preview_at_location(ext_loc, ext_addr, None);
            return vec![
                OperandJumpTarget::new(ext_addr, make_expr(ext_addr), preview)
                    .with_location(Some(ext_loc)),
            ];
        }

        if matches!(
            ext_loc,
            Location::External {
                space: ExternalSpace::Base,
                ..
            }
        ) && !self
            .address_map
            .candidates_for_addr(ext_addr, self.raw_data.len())
            .is_empty()
        {
            return self.expand_target_candidates(None, ext_addr, make_expr(ext_addr), None);
        }

        Vec::new()
    }

    /// Resolves deduplicated 16-bit targets from a [`BlockType::Address`] `.word` line.
    fn resolve_word_table_jump_targets(
        &self,
        line: &DisassemblyLine,
        line_off: usize,
    ) -> Vec<OperandJumpTarget> {
        let entry_count = line.bytes.len() / 2;
        if entry_count == 0 {
            return Vec::new();
        }

        let span_end = self.address_map.span_end_at(line_off, self.raw_data.len());
        let mut raw_entries = Vec::with_capacity(entry_count);
        for pair_idx in 0..entry_count {
            let word_pc = line_off + pair_idx * 2;
            let next_pc = word_pc + 1;
            let Some(word_addr) = self.address_map.offset_to_addr(word_pc) else {
                break;
            };
            if next_pc >= span_end
                || word_addr.0.checked_add(1).is_none()
                || self.address_map.offset_to_addr(next_pc).is_none()
            {
                break;
            }
            if self.block_types.get(word_pc) != Some(&BlockType::Address)
                || self.block_types.get(next_pc) != Some(&BlockType::Address)
            {
                break;
            }
            if (pair_idx > 0 && self.splitters.contains(&Location::Offset(word_pc)))
                || self.splitters.contains(&Location::Offset(next_pc))
            {
                break;
            }
            let byte_off = pair_idx * 2;
            let (Some(&lo), Some(&hi)) = (line.bytes.get(byte_off), line.bytes.get(byte_off + 1))
            else {
                break;
            };
            raw_entries.push((word_pc, Addr(u16::from_le_bytes([lo, hi]))));
        }

        self.collect_table_jump_targets(
            &line.operand,
            &raw_entries,
            |&(word_pc, raw_target)| {
                let site_loc = Location::Offset(word_pc);
                let pinned = self.annotations.get(site_loc).and_then(|e| e.target_region);
                let resolution = self.address_map.resolve_target(
                    Some(word_pc),
                    raw_target,
                    pinned,
                    self.raw_data.len(),
                );
                let current_scope_vars = Disassembler::formatter(self.settings.assembler)
                    .supports_scopes()
                    .then(|| {
                        self.enclosing_scope_for_offset(word_pc)
                            .and_then(|span| self.annotations.scope_vars(span.start))
                    })
                    .flatten();
                let SymbolicOutcome { sym: sym_opt, .. } = resolve_target_symbolic_outcome(
                    site_loc,
                    None,
                    &resolution,
                    raw_target,
                    OffsetAddressing::Absolute,
                    &self.labels,
                    &self.annotations,
                    &self.address_map,
                    current_scope_vars,
                );
                if let Some(sym) = sym_opt
                    && let Some(base_addr) = sym.base_addr(&self.address_map)
                {
                    return (
                        Some(site_loc),
                        base_addr,
                        Some(ResolutionTarget::Location(sym.base.to_location())),
                    );
                }
                (Some(site_loc), raw_target, Some(resolution))
            },
            |&(word_pc, raw_target), formatter| {
                let site_loc = Location::Offset(word_pc);
                let pinned = self.annotations.get(site_loc).and_then(|e| e.target_region);
                let resolution = self.address_map.resolve_target(
                    Some(word_pc),
                    raw_target,
                    pinned,
                    self.raw_data.len(),
                );
                let current_scope_vars = formatter
                    .supports_scopes()
                    .then(|| {
                        self.enclosing_scope_for_offset(word_pc)
                            .and_then(|span| self.annotations.scope_vars(span.start))
                    })
                    .flatten();
                resolve_target_symbol(
                    site_loc,
                    None,
                    &resolution,
                    raw_target,
                    OffsetAddressing::Absolute,
                    &self.address_map,
                    &self.labels,
                    &self.settings,
                    &self.annotations,
                    None,
                    None,
                    None,
                    current_scope_vars,
                    formatter.scope_resolution_separator(),
                    formatter.local_label_prefix(),
                    OffsetParentheses::Bare,
                    |base| formatter.format_address(base),
                )
                .label
                .unwrap_or_else(|| formatter.format_address(raw_target))
            },
        )
    }

    /// Resolves deduplicated 16-bit targets from either half of a split [`BlockType::LoHiAddress`]
    /// (`lo_first = true`) or [`BlockType::HiLoAddress`] (`lo_first = false`) byte table.
    fn resolve_split_table_jump_targets(
        &self,
        line: &DisassemblyLine,
        line_off: usize,
        lo_first: bool,
    ) -> Vec<OperandJumpTarget> {
        let line_end_off = line_off.saturating_add(line.bytes.len());
        let span_end = self.address_map.span_end_at(line_off, self.raw_data.len());

        let mut raw_entries = Vec::with_capacity(line.bytes.len());
        let mut cached_bounds: Option<(usize, usize, BlockType)> = None;
        for byte_idx in 0..line.bytes.len() {
            let pc = line_off + byte_idx;
            if pc >= span_end || self.address_map.offset_to_addr(pc).is_none() {
                continue;
            }
            let Some(&target_type) = self.block_types.get(pc) else {
                continue;
            };
            if !matches!(target_type, BlockType::LoHiAddress | BlockType::HiLoAddress) {
                continue;
            }
            let (run_start, count) = match cached_bounds {
                Some((start, len, cached_type))
                    if cached_type == target_type && pc >= start && pc < start + len =>
                {
                    (start, len)
                }
                _ => {
                    let bounds = self.split_table_subblock_bounds(pc, target_type);
                    cached_bounds = Some((bounds.0, bounds.1, target_type));
                    bounds
                }
            };
            let Some(pair) = self.split_table_pair_in_bounds(pc, target_type, run_start, count)
            else {
                continue;
            };
            let first_loc = Location::Offset(pair.first_off);
            let second_loc = Location::Offset(pair.second_off);
            let is_second_half = (line_off..line_end_off).contains(&pair.second_off);
            raw_entries.push((first_loc, second_loc, pair.raw_target, is_second_half));
        }

        self.collect_table_jump_targets(
            &line.operand,
            &raw_entries,
            |&(first_loc, second_loc, raw_target, _)| {
                let pinned = self
                    .annotations
                    .get(first_loc)
                    .and_then(|e| e.target_region)
                    .or_else(|| {
                        self.annotations
                            .get(second_loc)
                            .and_then(|e| e.target_region)
                    });
                let resolution = self.address_map.resolve_target(
                    first_loc.offset(),
                    raw_target,
                    pinned,
                    self.raw_data.len(),
                );
                let current_scope_vars = Disassembler::formatter(self.settings.assembler)
                    .supports_scopes()
                    .then(|| {
                        first_loc
                            .offset()
                            .and_then(|off| self.enclosing_scope_for_offset(off))
                            .and_then(|span| self.annotations.scope_vars(span.start))
                    })
                    .flatten();
                let SymbolicOutcome { sym: sym_opt, .. } = resolve_target_symbolic_outcome(
                    first_loc,
                    Some(second_loc),
                    &resolution,
                    raw_target,
                    OffsetAddressing::Absolute,
                    &self.labels,
                    &self.annotations,
                    &self.address_map,
                    current_scope_vars,
                );
                if let Some(sym) = sym_opt
                    && let Some(base_addr) = sym.base_addr(&self.address_map)
                {
                    return (
                        Some(first_loc),
                        base_addr,
                        Some(ResolutionTarget::Location(sym.base.to_location())),
                    );
                }
                (Some(first_loc), raw_target, Some(resolution))
            },
            |&(first_loc, second_loc, raw_target, is_second_half), formatter| {
                let prefix = if lo_first != is_second_half { '<' } else { '>' };
                let pinned = self
                    .annotations
                    .get(first_loc)
                    .and_then(|e| e.target_region)
                    .or_else(|| {
                        self.annotations
                            .get(second_loc)
                            .and_then(|e| e.target_region)
                    });
                let resolution = self.address_map.resolve_target(
                    first_loc.offset(),
                    raw_target,
                    pinned,
                    self.raw_data.len(),
                );
                let current_scope_vars = formatter
                    .supports_scopes()
                    .then(|| {
                        first_loc
                            .offset()
                            .and_then(|off| self.enclosing_scope_for_offset(off))
                            .and_then(|span| self.annotations.scope_vars(span.start))
                    })
                    .flatten();
                let inner = resolve_target_symbol(
                    first_loc,
                    Some(second_loc),
                    &resolution,
                    raw_target,
                    OffsetAddressing::Absolute,
                    &self.address_map,
                    &self.labels,
                    &self.settings,
                    &self.annotations,
                    None,
                    None,
                    None,
                    current_scope_vars,
                    formatter.scope_resolution_separator(),
                    formatter.local_label_prefix(),
                    OffsetParentheses::Parenthesized,
                    |base| formatter.format_address(base),
                )
                .label
                .unwrap_or_else(|| formatter.format_address(raw_target));
                format!("{prefix}{inner}")
            },
        )
    }

    /// Deduplicates table entries in left-to-right order and attaches target previews.
    #[must_use]
    fn collect_table_jump_targets<T, FTarget, FExpr>(
        &self,
        operand: &str,
        raw_entries: &[T],
        mut resolve_entry: FTarget,
        mut format_fallback_expr: FExpr,
    ) -> Vec<OperandJumpTarget>
    where
        FTarget: FnMut(&T) -> (Option<Location>, Addr, Option<ResolutionTarget>),
        FExpr: FnMut(&T, &dyn Formatter) -> String,
    {
        if raw_entries.is_empty() {
            return Vec::new();
        }

        let formatter = Disassembler::formatter(self.settings.assembler);
        let expr_parts = Self::split_operand_expressions(operand, raw_entries.len());
        let mut seen = BTreeSet::new();
        let preview_index = (raw_entries.len() >= 2).then(|| JumpTargetIndex::new(self));
        let mut out = Vec::with_capacity(raw_entries.len());

        for (idx, entry) in raw_entries.iter().enumerate() {
            let (site_loc, target_addr, explicit_res) = resolve_entry(entry);
            let operand_expr =
                if let Some(part) = expr_parts.as_ref().and_then(|parts| parts.get(idx)) {
                    (*part).to_string()
                } else {
                    format_fallback_expr(entry, formatter)
                };

            let candidates = match explicit_res {
                Some(ResolutionTarget::Location(loc)) => {
                    let preview = self.build_target_preview_at_location(
                        loc,
                        target_addr,
                        preview_index.as_ref(),
                    );
                    vec![
                        OperandJumpTarget::new(target_addr, operand_expr, preview)
                            .with_location(Some(loc)),
                    ]
                }
                Some(ResolutionTarget::Ambiguous(_)) | None => self.expand_target_candidates(
                    site_loc,
                    target_addr,
                    operand_expr,
                    preview_index.as_ref(),
                ),
            };

            for cand in candidates {
                let dedup_key = (cand.target_address, cand.target_location);
                if seen.insert(dedup_key) {
                    out.push(cand);
                }
            }
        }

        out
    }

    /// Splits a comma-separated data operand string when it yields exact `expected_count` non-empty terms.
    #[must_use]
    fn split_operand_expressions(operand: &str, expected_count: usize) -> Option<Vec<&str>> {
        if expected_count == 0 || operand.trim().is_empty() {
            return None;
        }
        // Require exact arity on `", "` so malformed or hand-crafted strings fall back to
        // per-entry symbol lookup instead of misaligning expressions across entries.
        let parts: Vec<&str> = operand.split(", ").map(str::trim).collect();
        if parts.len() == expected_count && parts.iter().all(|part| !part.is_empty()) {
            Some(parts)
        } else {
            None
        }
    }

    /// Formats a preview string from a resolved disassembly row index.
    #[must_use]
    fn format_line_preview(&self, line_idx: usize) -> Option<String> {
        let target_line = self.disassembly.get(line_idx)?;
        let mnemonic = target_line.mnemonic.trim();
        let operand = target_line.operand.trim();
        if target_line.external_label_address.is_some() {
            return (!mnemonic.is_empty()).then(|| mnemonic.to_string());
        }
        if !mnemonic.is_empty() {
            return Some(if operand.is_empty() {
                mnemonic.to_string()
            } else {
                format!("{mnemonic} {operand}")
            });
        }
        target_line
            .label
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
    }

    /// Builds a single-line preview for a concrete destination `location` and `target_address`.
    #[must_use]
    fn build_target_preview_at_location(
        &self,
        location: Location,
        target_address: Addr,
        preview_index: Option<&JumpTargetIndex>,
    ) -> Option<String> {
        if let Location::PreLabel(region_id) = location {
            return self.build_target_preview_for_pre_label(region_id, target_address);
        }
        let resolved_idx = match preview_index {
            Some(idx) => idx.resolve_content_line_index_at_location(self, location),
            None => navigation::resolve_jump_content_line_index_at_location(self, location),
        };
        if let Some(line_idx) = resolved_idx {
            return self.format_line_preview(line_idx);
        }

        let formatter = Disassembler::formatter(self.settings.assembler);
        let labels = self.effective_labels_at_location(location);
        if let Some(label) = resolve_label(labels, target_address.into(), &self.settings) {
            let name = apply_local_prefix(
                &label.name,
                label.label_type,
                formatter.local_label_prefix(),
            );
            Some(format!("{name} (out of range)"))
        } else {
            Some("(out of range)".to_string())
        }
    }

    /// Builds a single-line preview for a [`RegionId`] `PreLabel` target.
    #[must_use]
    fn build_target_preview_for_pre_label(
        &self,
        region_id: RegionId,
        target_address: Addr,
    ) -> Option<String> {
        if let Some(line_idx) =
            navigation::resolve_jump_content_line_index_for_pre_label(self, region_id)
            && let Some(preview) = self.format_line_preview(line_idx)
        {
            return Some(preview);
        }
        self.effective_pre_label(region_id)
            .map(|name| format!("{name} (${:04X})", target_address.0))
    }

    /// Builds a single-line preview at `target_address`, using `preview_index` when supplied so
    /// multi-entry tables resolve previews in `O(log L)` per unique target.
    #[must_use]
    fn build_target_preview_with_index(
        &self,
        target_address: Addr,
        preview_index: Option<&JumpTargetIndex>,
    ) -> Option<String> {
        let resolved_idx = match preview_index {
            Some(idx) => idx.resolve_content_line_index(self, target_address),
            None => navigation::resolve_jump_content_line_index(self, target_address),
        };
        if let Some(line_idx) = resolved_idx {
            return self.format_line_preview(line_idx);
        }

        let formatter = Disassembler::formatter(self.settings.assembler);
        let labels = self.effective_labels_at(target_address);
        if let Some(label) = resolve_label(labels, target_address.into(), &self.settings) {
            let name = apply_local_prefix(
                &label.name,
                label.label_type,
                formatter.local_label_prefix(),
            );
            Some(format!("{name} (out of range)"))
        } else {
            Some("(out of range)".to_string())
        }
    }

    /// Collects every matching [`OperandJumpTarget`] destination for `target_addr` (including
    /// candidates inside isolated regions) plus any matching physical `PreLabel` region, used to
    /// disambiguate global `GoToAddress` jumps across overlays.
    #[must_use]
    pub fn jump_targets_for_address(&self, target_addr: Addr) -> Vec<OperandJumpTarget> {
        let candidates = self
            .address_map
            .all_offset_candidates_for_addr(target_addr, self.raw_data.len());
        let pre_region = self.find_active_pre_label_region(target_addr);
        let total = candidates.len() + usize::from(pre_region.is_some());
        if total == 0 {
            return Vec::new();
        }
        let formatter = Disassembler::formatter(self.settings.assembler);
        let addr_str = formatter.format_address(target_addr);
        if total == 1 {
            if let &[candidate] = candidates.as_slice() {
                let loc = Location::Offset(candidate.offset);
                let preview = self.build_target_preview_at_location(loc, target_addr, None);
                return vec![
                    OperandJumpTarget::new(target_addr, addr_str, preview).with_location(Some(loc)),
                ];
            }
            if let Some(region) = pre_region {
                let preview = self.effective_pre_label(region.id).map(str::to_string);
                return vec![
                    OperandJumpTarget::new(target_addr, addr_str, preview)
                        .with_location(Some(Location::PreLabel(region.id))),
                ];
            }
        }
        let preview_index = JumpTargetIndex::new(self);
        let mut out: Vec<OperandJumpTarget> = candidates
            .into_iter()
            .map(|candidate| {
                let loc = Location::Offset(candidate.offset);
                let tag = self.format_target_space_tag(candidate.space);
                let preview =
                    self.build_target_preview_at_location(loc, target_addr, Some(&preview_index));
                OperandJumpTarget::new(target_addr, format!("{addr_str} [{tag}]"), preview)
                    .with_location(Some(loc))
            })
            .collect();
        if let Some(region) = pre_region {
            let preview = self.effective_pre_label(region.id).map(str::to_string);
            out.push(
                OperandJumpTarget::new(
                    target_addr,
                    format!("{addr_str} [R{} pre]", region.id.0),
                    preview,
                )
                .with_location(Some(Location::PreLabel(region.id))),
            );
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::super::address_map::{AddressRegion, Location, RegionId, RegionKind};
    use super::super::app_state::AppState;
    use super::super::project::Label;
    use super::super::types::{
        Addr, Assembler, BlockType, EnumDefinition, ImmediateFormat, LabelKind, LabelType,
        OffsetRadix, OperandJumpTarget, SymbolicOffset, SymbolicOffsetBase,
    };
    use crate::cpu;
    use crate::disassembler::{DisassemblyLine, DisassemblyLineKind};

    fn loc(state: &AppState, addr: Addr) -> Location {
        state.addr_to_location_fallback(addr)
    }

    fn sym_loc(state: &AppState, base: Addr, offset: i16, radix: OffsetRadix) -> SymbolicOffset {
        SymbolicOffset {
            base: SymbolicOffsetBase::Location(state.addr_to_location_fallback(base)),
            offset,
            radix,
        }
    }

    #[test]
    fn test_get_line_index_skips_headers() {
        let mut app_state = AppState::new();
        app_state.set_origin(Addr(0x0801));
        app_state.raw_data = vec![
            0xA9, 0x00, // LDA #$00
            0x85, 0x02, // STA $02
            0x20, 0x00, 0x10, // JSR $1000
            0x60, // RTS
        ];
        app_state.block_types = vec![BlockType::Code; app_state.raw_data.len()];

        // Add an external label at address below origin → causes header lines at address 0
        let zp_loc = loc(&app_state, Addr(0x0002));
        app_state.labels.entry(zp_loc).or_default().push(Label {
            name: "SOME_ZP".to_string(),
            kind: LabelKind::User,
            label_type: LabelType::ZeroPageField,
        });
        let ext_loc = loc(&app_state, Addr(0x1000));
        app_state.labels.entry(ext_loc).or_default().push(Label {
            name: "ext_sub".to_string(),
            kind: LabelKind::User,
            label_type: LabelType::ExternalJump,
        });
        app_state.settings.all_labels = true;

        app_state.disassemble();

        // line_index_for_address(0x0801) should land on the first *content* line
        // (after external label definitions), not on a label-only line
        let idx = app_state
            .line_index_for_address(Addr(0x0801))
            .expect("Should find a line at the origin address $0801");

        let line = &app_state.disassembly[idx];
        assert_eq!(
            line.address,
            Addr(0x0801),
            "Returned line should be at $0801, not a header"
        );
        assert!(
            !line.bytes.is_empty(),
            "Returned line should have real opcode bytes"
        );
    }

    #[test]
    fn test_get_line_index_with_collapsed_block() {
        let mut app_state = AppState::new();
        app_state.set_origin(Addr(0xC000));
        app_state.raw_data = vec![0xEA; 10]; // 10 NOPs
        app_state.block_types = vec![BlockType::Code; 10];

        // Collapse bytes at offsets 3..6 (addresses $C003..$C006)
        app_state.collapsed_blocks.push((3, 6));
        app_state.disassemble();

        // $C004 falls inside the collapsed block → should return the line at $C003
        let idx = app_state
            .line_index_containing_address(Addr(0xC004))
            .expect("line containing $C004 should exist");
        let line = &app_state.disassembly[idx];
        assert_eq!(line.address, Addr(0xC003));
    }

    /// Regression test: when `all_labels = true` and the fourth pass of
    /// `line_index_for_address` ("first line with address >= target") is
    /// triggered, it must prefer *content* lines over external-label definition
    /// lines that are prepended at the start of `disassembly` and may have
    /// addresses larger than the target.
    ///
    /// This was the root cause of the hex-dump right-arrow causing the
    /// disassembly cursor to jump to the "external labels" section.
    #[test]
    fn test_get_line_index_prefers_content_over_external_label_on_third_pass() {
        use super::super::project::Label;

        // Two code bytes at $3A20 (comes AFTER the queried address $3A10).
        // With `all_labels = true` and an external label at $9000, the external
        // label line is prepended before the main disassembly body. The old
        // "first address >= target" pass would return the $9000 label line
        // (which appears before $3A20 in the array); the new pass must skip it
        // and return the $3A20 content line instead.
        let mut app_state = AppState::new();
        app_state.set_origin(Addr(0x3A20));
        app_state.raw_data = vec![0xEA, 0x60]; // NOP ; RTS
        app_state.block_types = vec![BlockType::Code; 2];

        // External label at $9000 — higher than origin $3A20, so it gets
        // prepended by `all_labels = true` before $3A20 in the disassembly array.
        let ext_loc = loc(&app_state, Addr(0x9000));
        app_state.labels.entry(ext_loc).or_default().push(Label {
            name: "ext_high".to_string(),
            kind: LabelKind::User,
            label_type: LabelType::ExternalJump,
        });
        app_state.settings.all_labels = true;
        app_state.disassemble();

        // Ask for $3A10 — below origin $3A20, so passes 1, 2, and 3 find nothing.
        // The fourth pass must return the first *content* line ($3A20 NOP),
        // not the external label definition at $9000.
        let idx = app_state
            .line_index_for_address(Addr(0x3A10))
            .expect("Should find a line for $3A10");
        let line = &app_state.disassembly[idx];
        assert!(
            !line.bytes.is_empty(),
            "Returned line must have content bytes, not be a label-only external definition \
             (got address ${:04X})",
            line.address.0
        );
        assert_eq!(
            line.address,
            Addr(0x3A20),
            "Returned line should be the first real content line at $3A20"
        );
    }

    #[test]
    fn test_perform_analysis_regenerates_arrows() {
        let mut app_state = AppState::new();
        app_state.set_origin(Addr(0xC000));
        // beq $C005 ; nop ; nop ; nop ; rts
        app_state.raw_data = vec![0xF0, 0x03, 0xEA, 0xEA, 0xEA, 0x60];
        app_state.block_types = vec![BlockType::Code; 6];

        app_state.disassemble();
        assert!(
            !app_state.cached_arrows.is_empty(),
            "BEQ should produce an arrow"
        );
    }

    #[test]
    fn test_beq_forward_branch_arrow_with_intervening_instructions() {
        // Reproduces the pattern from user's binary around $1331-$1340:
        //   $1331: DEX           (CA)
        //   $1332: CPX #$00      (E0 00)
        //   $1334: BEQ +$0A      (F0 0A) -> $1340
        //   $1336: LDA $4A       (A5 4A)
        //   $1338: CLC           (18)
        //   $1339: ADC #$04      (69 04)
        //   $133B: STA $4A       (85 4A)
        //   $133D: JMP $1331     (4C 31 13) -> points back to first instruction
        //   $1340: LDX $0802     (AE 02 08)
        let mut app_state = AppState::new();
        app_state.set_origin(Addr(0x1331));
        app_state.raw_data = vec![
            0xCA, // DEX
            0xE0, 0x00, // CPX #$00
            0xF0, 0x0A, // BEQ $1340  (target = $1334 + 2 + $0A = $1340)
            0xA5, 0x4A, // LDA $4A
            0x18, // CLC
            0x69, 0x04, // ADC #$04
            0x85, 0x4A, // STA $4A
            0x4C, 0x31, 0x13, // JMP $1331
            0xAE, 0x02, 0x08, // LDX $0802
        ];
        app_state.block_types = vec![BlockType::Code; app_state.raw_data.len()];

        app_state.disassemble();

        // There should be at least 2 arrows:
        // 1. BEQ $1334 -> $1340 (forward branch)
        // 2. JMP $133D -> $1331 (backward jump)
        assert!(
            app_state.cached_arrows.len() >= 2,
            "Expected at least 2 arrows (BEQ + JMP), got {}",
            app_state.cached_arrows.len()
        );

        // Find the BEQ arrow specifically ($1334 -> $1340)
        let beq = app_state
            .cached_arrows
            .iter()
            .find(|a| a.target_addr == Some(Addr(0x1340)))
            .expect("BEQ $1340 arrow should be present in cached_arrows");
        assert!(
            beq.start < beq.end,
            "BEQ forward branch should have start < end"
        );

        // Find the JMP arrow ($133D -> $1331)
        let jmp = app_state
            .cached_arrows
            .iter()
            .find(|a| a.target_addr == Some(Addr(0x1331)))
            .expect("JMP $1331 arrow should be present in cached_arrows");
        assert!(jmp.start > jmp.end, "JMP backward should have start > end");
    }

    #[test]
    fn test_compute_cached_arrows_ignores_external_label_equates() {
        use super::super::project::Label;

        let mut app_state = AppState::new();
        app_state.set_origin(Addr(0x0801));
        app_state.raw_data = vec![
            0x20, 0xD2, 0xFF, // JSR $FFD2
            0x60, // RTS
        ];
        app_state.block_types = vec![BlockType::Code; app_state.raw_data.len()];
        let chrout_loc = loc(&app_state, Addr(0xFFD2));
        app_state.labels.entry(chrout_loc).or_default().push(Label {
            name: "CHROUT".to_string(),
            kind: LabelKind::User,
            label_type: LabelType::ExternalJump,
        });
        app_state.settings.all_labels = true;

        app_state.disassemble();

        assert!(
            app_state.cached_arrows.is_empty(),
            "JSR to external equate $FFD2 must not produce a cached arrow"
        );
    }

    #[test]
    fn test_compute_cached_arrows_targets_collapsed_block_interior() {
        let mut app_state = AppState::new();
        app_state.set_origin(Addr(0xC000));
        // $C000: BEQ $C005 (F0 03), followed by 6 NOPs at $C002..=$C007
        app_state.raw_data = vec![0xF0, 0x03, 0xEA, 0xEA, 0xEA, 0xEA, 0xEA, 0xEA];
        app_state.block_types = vec![BlockType::Code; 8];
        // Collapse offsets 2..=6 ($C002..=$C006), so $C005 is inside the collapsed block
        app_state.collapsed_blocks.push((2, 6));

        app_state.disassemble();

        assert_eq!(app_state.cached_arrows.len(), 1);
        let arrow = &app_state.cached_arrows[0];
        assert_eq!(arrow.target_addr, Some(Addr(0xC005)));
        assert_eq!(app_state.disassembly[arrow.end].address, Addr(0xC002));
        assert!(app_state.disassembly[arrow.end].is_collapsed);
    }

    #[test]
    fn test_get_line_index_containing_address_isolates_zero_enum_preamble_headers() {
        use crate::disassembler::{DisassemblyLine, DisassemblyLineKind};

        // 1. Out-of-range `$0000`: enum preamble headers at `$0000` must never match unless an
        // external equate exists for `$0000`.
        let mut state = AppState::new();
        state.set_origin(Addr(0x0801));
        state.raw_data = vec![0x60]; // RTS at $0801
        state.block_types = vec![BlockType::Code];
        let header = || DisassemblyLine {
            address: Addr::ZERO,
            bytes: Vec::new(),
            mnemonic: "; enum State".to_string(),
            operand: String::new(),
            comment: String::new(),
            line_comment: None,
            label: None,
            opcode: None,
            show_bytes: false,
            target_address: None,
            external_label_address: None,
            is_collapsed: false,
            kind: DisassemblyLineKind::HeaderComment,
            file_offset: None,
            region_id: None,
        };
        state.disassembly = vec![
            header(),
            DisassemblyLine {
                address: Addr(0x0801),
                bytes: vec![0x60],
                mnemonic: "rts".to_string(),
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
            },
        ];
        assert_eq!(state.line_index_containing_address(Addr::ZERO), None);

        // Adding a `$0000` external equate after the enum preamble must resolve to that equate row.
        state.disassembly.insert(
            1,
            DisassemblyLine {
                address: Addr::ZERO,
                bytes: Vec::new(),
                mnemonic: "zp_zero = $00".to_string(),
                operand: String::new(),
                comment: String::new(),
                line_comment: None,
                label: None,
                opcode: None,
                show_bytes: true,
                target_address: None,
                external_label_address: Some(Addr::ZERO),
                is_collapsed: false,
                kind: DisassemblyLineKind::ExternalEquate(Addr::ZERO),
                file_offset: None,
                region_id: None,
            },
        );
        assert_eq!(state.line_index_containing_address(Addr::ZERO), Some(1));

        // 2. Origin `$0000` with enum preamble before a `$0000` collapsed block and before an
        // uncollapsed `$0000` body row must hit the collapsed summary row / byte-bearing row, not index 0.
        let mut collapsed_state = AppState::new();
        collapsed_state.set_origin(Addr::ZERO);
        collapsed_state.raw_data = vec![0xEA, 0xEA];
        collapsed_state.block_types = vec![BlockType::Code, BlockType::Code];
        collapsed_state.collapsed_blocks = vec![(0, 1)];
        collapsed_state.disassembly = vec![
            header(),
            DisassemblyLine {
                address: Addr::ZERO,
                bytes: Vec::new(),
                mnemonic: "; Collapsed Code block from $0000-$0001".to_string(),
                operand: String::new(),
                comment: String::new(),
                line_comment: None,
                label: None,
                opcode: None,
                show_bytes: false,
                target_address: None,
                external_label_address: None,
                is_collapsed: true,
                kind: DisassemblyLineKind::CollapsedBlock,
                file_offset: Some(0),
                region_id: None,
            },
        ];
        assert_eq!(
            collapsed_state.line_index_containing_address(Addr::ZERO),
            Some(1)
        );
        assert_eq!(
            collapsed_state.line_index_containing_address(Addr(0x0001)),
            Some(1)
        );

        let mut body_state = AppState::new();
        body_state.set_origin(Addr::ZERO);
        body_state.raw_data = vec![0xEA, 0x60];
        body_state.block_types = vec![BlockType::Code, BlockType::Code];
        body_state.disassembly = vec![
            header(),
            DisassemblyLine {
                address: Addr::ZERO,
                bytes: vec![0xEA],
                mnemonic: "nop".to_string(),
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
            },
        ];
        assert_eq!(
            body_state.line_index_containing_address(Addr::ZERO),
            Some(1)
        );
    }

    #[test]
    fn core_dis_01_code_absolute_indirect_indexed_preserves_operand() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        // $1000: LDA $1234,X (BD 34 12)
        // $1003: JMP ($1234) (6C 34 12)
        // $1006: JSR $1234   (20 34 12)
        // $1009: RTS         (60)
        state.raw_data = vec![0xBD, 0x34, 0x12, 0x6C, 0x34, 0x12, 0x20, 0x34, 0x12, 0x60];
        state.block_types = vec![BlockType::Code; state.raw_data.len()];
        state.disassemble();

        let lda_line = state
            .disassembly
            .iter()
            .find(|l| l.address == Addr(0x1000) && l.opcode.is_some())
            .expect("LDA $1234,X line");
        assert_eq!(
            state.resolve_disassembly_jump_targets(lda_line),
            vec![
                OperandJumpTarget::new(
                    Addr(0x1234),
                    lda_line.operand.trim(),
                    Some("(out of range)".to_string()),
                )
                .with_location(Some(Location::external_base(Addr(0x1234))))
            ]
        );
        assert!(lda_line.operand.contains(','));

        let jmp_line = state
            .disassembly
            .iter()
            .find(|l| l.address == Addr(0x1003) && l.opcode.is_some())
            .expect("JMP ($1234) line");
        assert_eq!(
            state.resolve_disassembly_jump_targets(jmp_line),
            vec![
                OperandJumpTarget::new(
                    Addr(0x1234),
                    jmp_line.operand.trim(),
                    Some("(out of range)".to_string()),
                )
                .with_location(Some(Location::external_base(Addr(0x1234))))
            ]
        );

        let jsr_line = state
            .disassembly
            .iter()
            .find(|l| l.address == Addr(0x1006) && l.opcode.is_some())
            .expect("JSR $1234 line");
        assert_eq!(
            state.resolve_disassembly_jump_targets(jsr_line),
            vec![
                OperandJumpTarget::new(
                    Addr(0x1234),
                    jsr_line.operand.trim(),
                    Some("(out of range)".to_string()),
                )
                .with_location(Some(Location::external_base(Addr(0x1234))))
            ]
        );
    }

    #[test]
    fn core_dis_02_code_relative_branch_resolves_target_and_preview() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        // $1000: BNE $1004 (D0 02), $1002: NOP (EA), $1003: NOP (EA), $1004: RTS (60), $1005: BNE $1000 (D0 F9)
        state.raw_data = vec![0xD0, 0x02, 0xEA, 0xEA, 0x60, 0xD0, 0xF9];
        state.block_types = vec![BlockType::Code; state.raw_data.len()];
        state.disassemble();

        let fwd_line = state
            .disassembly
            .iter()
            .find(|l| l.address == Addr(0x1000) && l.opcode.is_some())
            .expect("forward BNE");
        assert_eq!(
            state.resolve_disassembly_jump_targets(fwd_line),
            vec![
                OperandJumpTarget::new(
                    Addr(0x1004),
                    fwd_line.operand.trim(),
                    Some("rts".to_string()),
                )
                .with_location(Some(Location::Offset(4)))
            ]
        );

        let back_line = state
            .disassembly
            .iter()
            .find(|l| l.address == Addr(0x1005) && l.opcode.is_some())
            .expect("backward BNE");
        assert_eq!(
            state.resolve_disassembly_jump_targets(back_line),
            vec![
                OperandJumpTarget::new(
                    Addr(0x1000),
                    back_line.operand.trim(),
                    Some(format!(
                        "{} {}",
                        fwd_line.mnemonic.trim(),
                        fwd_line.operand.trim()
                    )),
                )
                .with_location(Some(Location::Offset(0)))
            ]
        );
    }

    #[test]
    fn core_dis_03_code_immediate_formatted_and_plain() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        // $1000: LDA #$FF (LowByte of $10FF, Tier 1 sym offset base = $1100 - 1)
        // $1002: LDX #$11 (HighByte of $1100)
        // $1004: LDY #$05 (plain hex immediate -> no jump target)
        state.raw_data = vec![0xA9, 0xFF, 0xA2, 0x11, 0xA0, 0x05];
        state.block_types = vec![BlockType::Code; state.raw_data.len()];
        let loc_1000 = loc(&state, Addr(0x1000));
        let loc_1002 = loc(&state, Addr(0x1002));
        let loc_1100 = loc(&state, Addr(0x1100));
        let sym_1100 = sym_loc(&state, Addr(0x1100), -1, OffsetRadix::Decimal);
        state.annotations.update(loc_1000, |e| {
            e.immediate_format = Some(ImmediateFormat::LowByte(Addr(0x10FF)));
            e.operand_offset = Some(sym_1100);
        });
        state.annotations.update(loc_1002, |e| {
            e.immediate_format = Some(ImmediateFormat::HighByte(Addr(0x1100)));
        });
        state.labels.insert(
            loc_1100,
            vec![Label {
                name: "sub_1100".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::Subroutine,
            }],
        );
        state.disassemble();

        let lda_line = state
            .disassembly
            .iter()
            .find(|l| l.address == Addr(0x1000) && l.opcode.is_some())
            .expect("LDA #<(sub_1100 - 1)");
        assert_eq!(
            state.resolve_disassembly_jump_targets(lda_line),
            vec![
                OperandJumpTarget::new(
                    Addr(0x1100),
                    lda_line.operand.trim(),
                    Some("sub_1100 (out of range)".to_string()),
                )
                .with_location(Some(Location::external_base(Addr(0x1100))))
            ]
        );

        let ldx_line = state
            .disassembly
            .iter()
            .find(|l| l.address == Addr(0x1002) && l.opcode.is_some())
            .expect("LDX #>sub_1100");
        assert_eq!(
            state.resolve_disassembly_jump_targets(ldx_line),
            vec![
                OperandJumpTarget::new(
                    Addr(0x1100),
                    ldx_line.operand.trim(),
                    Some("sub_1100 (out of range)".to_string()),
                )
                .with_location(Some(Location::external_base(Addr(0x1100))))
            ]
        );

        let ldy_line = state
            .disassembly
            .iter()
            .find(|l| l.address == Addr(0x1004) && l.opcode.is_some())
            .expect("plain LDY #$05");
        assert!(state.resolve_disassembly_jump_targets(ldy_line).is_empty());
    }

    #[test]
    fn core_dis_04_code_zero_page_symbolic_offset_respects_zp_bound() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        // $1000: LDA $04,X (B5 04) -> Tier 1 base $0002 + 2 (valid ZP <= $00FF)
        // $1002: STA $06   (85 06) -> Tier 1 base $0200 (invalid ZP > $00FF -> ignored, stays $0006)
        state.raw_data = vec![0xB5, 0x04, 0x85, 0x06];
        state.block_types = vec![BlockType::Code; state.raw_data.len()];
        let loc_1000 = loc(&state, Addr(0x1000));
        let loc_1002 = loc(&state, Addr(0x1002));
        let loc_0002 = loc(&state, Addr(0x0002));
        let sym_0002 = sym_loc(&state, Addr(0x0002), 2, OffsetRadix::Decimal);
        let sym_0200 = sym_loc(&state, Addr(0x0200), -0x01FA, OffsetRadix::Decimal);
        state.annotations.update(loc_1000, |e| {
            e.operand_offset = Some(sym_0002);
        });
        state.annotations.update(loc_1002, |e| {
            e.operand_offset = Some(sym_0200);
        });
        state.labels.insert(
            loc_0002,
            vec![Label {
                name: "zp_ptr".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::ZeroPagePointer,
            }],
        );
        state.disassemble();

        let lda_line = state
            .disassembly
            .iter()
            .find(|l| l.address == Addr(0x1000) && l.opcode.is_some())
            .expect("LDA zp_ptr + 2,x");
        assert_eq!(
            state.resolve_disassembly_jump_targets(lda_line),
            vec![
                OperandJumpTarget::new(
                    Addr(0x0002),
                    lda_line.operand.trim(),
                    Some("zp_ptr (out of range)".to_string()),
                )
                .with_location(Some(Location::external_base(Addr(0x0002))))
            ]
        );

        let sta_line = state
            .disassembly
            .iter()
            .find(|l| l.address == Addr(0x1002) && l.opcode.is_some())
            .expect("STA $06");
        assert_eq!(
            state.resolve_disassembly_jump_targets(sta_line),
            vec![
                OperandJumpTarget::new(
                    Addr(0x0006),
                    sta_line.operand.trim(),
                    Some("(out of range)".to_string()),
                )
                .with_location(Some(Location::external_base(Addr(0x0006))))
            ]
        );

        // When `all_labels` emits the external equate `zp_ptr = $02`, preview resolves to the equate row.
        state.settings.all_labels = true;
        state.disassemble();
        let lda_line_with_eq = state
            .disassembly
            .iter()
            .find(|l| l.address == Addr(0x1000) && l.opcode.is_some())
            .expect("LDA zp_ptr + 2,x with all_labels");
        assert_eq!(
            state.resolve_disassembly_jump_targets(lda_line_with_eq),
            vec![
                OperandJumpTarget::new(
                    Addr(0x0002),
                    lda_line_with_eq.operand.trim(),
                    Some("zp_ptr = $02".to_string()),
                )
                .with_location(Some(Location::external_base(Addr(0x0002))))
            ]
        );
    }

    #[test]
    fn core_dis_05_out_of_range_target_preview_uses_system_labels_unless_excluded() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        // $1000: JSR $FFD2 (20 D2 FF), $1003: JSR $DEAD (20 AD DE)
        state.raw_data = vec![0x20, 0xD2, 0xFF, 0x20, 0xAD, 0xDE];
        state.block_types = vec![BlockType::Code; state.raw_data.len()];
        state.settings.all_labels = false;
        state.system_labels.insert(
            Addr(0xFFD2),
            vec![Label {
                name: "KERNAL_CHROUT".to_string(),
                kind: LabelKind::System,
                label_type: LabelType::Predefined,
            }],
        );
        state.disassemble();

        let chrout_line = state
            .disassembly
            .iter()
            .find(|l| l.address == Addr(0x1000) && l.opcode.is_some())
            .expect("JSR $FFD2");
        assert_eq!(
            state.resolve_disassembly_jump_targets(chrout_line),
            vec![
                OperandJumpTarget::new(
                    Addr(0xFFD2),
                    chrout_line.operand.trim(),
                    Some("KERNAL_CHROUT (out of range)".to_string()),
                )
                .with_location(Some(Location::external_base(Addr(0xFFD2))))
            ]
        );

        let unknown_line = state
            .disassembly
            .iter()
            .find(|l| l.address == Addr(0x1003) && l.opcode.is_some())
            .expect("JSR $DEAD");
        assert_eq!(
            state.resolve_disassembly_jump_targets(unknown_line),
            vec![
                OperandJumpTarget::new(
                    Addr(0xDEAD),
                    unknown_line.operand.trim(),
                    Some("(out of range)".to_string()),
                )
                .with_location(Some(Location::external_base(Addr(0xDEAD))))
            ]
        );

        // Excluded `$FFD2` omits the system label and renders bare `(out of range)`.
        state.excluded_addresses.insert(Addr(0xFFD2));
        state.disassemble();
        let chrout_excluded = state
            .disassembly
            .iter()
            .find(|l| l.address == Addr(0x1000) && l.opcode.is_some())
            .expect("JSR $FFD2 excluded");
        assert_eq!(
            state.resolve_disassembly_jump_targets(chrout_excluded),
            vec![
                OperandJumpTarget::new(
                    Addr(0xFFD2),
                    chrout_excluded.operand.trim(),
                    Some("(out of range)".to_string()),
                )
                .with_location(Some(Location::external_base(Addr(0xFFD2))))
            ]
        );
    }

    #[test]
    fn core_dis_06_address_word_table_multi_targets_and_symbolic_offset() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        // $1000..=$1003: Address table [$1004, $1006] where entry 1 redirects via Tier 1
        // to $1007 - 1 (base $1007, actual raw word $1006 -> `$1007` is LDA #$01).
        // $1004: RTS (60)
        // $1005: NOP (EA)
        // $1006: NOP (EA)
        // $1007: LDA #$01 (A9 01)
        state.raw_data = vec![0x04, 0x10, 0x06, 0x10, 0x60, 0xEA, 0xEA, 0xA9, 0x01];
        state.block_types = vec![
            BlockType::Address,
            BlockType::Address,
            BlockType::Address,
            BlockType::Address,
            BlockType::Code,
            BlockType::Code,
            BlockType::Code,
            BlockType::Code,
            BlockType::Code,
        ];
        let loc_1002 = loc(&state, Addr(0x1002));
        let loc_1004 = loc(&state, Addr(0x1004));
        let loc_1007 = loc(&state, Addr(0x1007));
        let sym_1007 = sym_loc(&state, Addr(0x1007), -1, OffsetRadix::Decimal);
        state.annotations.update(loc_1002, |e| {
            e.operand_offset = Some(sym_1007);
        });
        state.labels.insert(
            loc_1004,
            vec![Label {
                name: "handler_a".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::Subroutine,
            }],
        );
        state.labels.insert(
            loc_1007,
            vec![Label {
                name: "handler_b".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::Subroutine,
            }],
        );
        state.disassemble();

        let word_line = state
            .disassembly
            .iter()
            .find(|l| l.address == Addr(0x1000) && !l.bytes.is_empty())
            .expect(".word table line");
        assert_eq!(
            state.resolve_disassembly_jump_targets(word_line),
            vec![
                OperandJumpTarget::new(Addr(0x1004), "handler_a", Some("rts".to_string()))
                    .with_location(Some(Location::Offset(4))),
                OperandJumpTarget::new(Addr(0x1007), "handler_b - 1", Some("lda #$01".to_string()))
                    .with_location(Some(Location::Offset(7))),
            ]
        );
    }

    #[test]
    fn core_dis_07_address_word_table_deduplicates_preserving_leftmost_expr() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        // $1000..=$1005: Address table with raw words [$1008, $1009, $100A]:
        // - entry 0 ($1000): raw $1008 -> base target_a (`target_a`)
        // - entry 1 ($1002): raw $1009 -> Tier 1 base target_a (`target_a + 1`) -> deduped against entry 0!
        // - entry 2 ($1004): raw $100A -> `target_b`
        // $1006..=$1007: RTS, NOP padding; $1008: RTS; $1009: NOP; $100A: NOP
        state.raw_data = vec![
            0x08, 0x10, 0x09, 0x10, 0x0A, 0x10, 0x60, 0xEA, 0x60, 0xEA, 0xEA,
        ];
        state.block_types = vec![
            BlockType::Address,
            BlockType::Address,
            BlockType::Address,
            BlockType::Address,
            BlockType::Address,
            BlockType::Address,
            BlockType::Code,
            BlockType::Code,
            BlockType::Code,
            BlockType::Code,
            BlockType::Code,
        ];
        let loc_1002 = loc(&state, Addr(0x1002));
        let loc_1008 = loc(&state, Addr(0x1008));
        let loc_100a = loc(&state, Addr(0x100A));
        let sym_1008 = sym_loc(&state, Addr(0x1008), 1, OffsetRadix::Decimal);
        state.annotations.update(loc_1002, |e| {
            e.operand_offset = Some(sym_1008);
        });
        state.labels.insert(
            loc_1008,
            vec![Label {
                name: "target_a".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::Subroutine,
            }],
        );
        state.labels.insert(
            loc_100a,
            vec![Label {
                name: "target_b".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::Subroutine,
            }],
        );
        state.disassemble();

        let word_line = state
            .disassembly
            .iter()
            .find(|l| l.address == Addr(0x1000) && !l.bytes.is_empty())
            .expect(".word table line");
        assert_eq!(
            state.resolve_disassembly_jump_targets(word_line),
            vec![
                OperandJumpTarget::new(Addr(0x1008), "target_a", Some("rts".to_string()))
                    .with_location(Some(Location::Offset(8))),
                OperandJumpTarget::new(Addr(0x100A), "target_b", Some("nop".to_string()))
                    .with_location(Some(Location::Offset(10))),
            ]
        );
    }

    #[test]
    fn core_dis_08_address_word_table_breaks_on_mid_word_virtual_splitter() {
        use crate::disassembler::DisassemblyLine;

        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        // 4-byte Address region at $1000..=$1003, plus RTS at $1004
        state.raw_data = vec![0x04, 0x10, 0x05, 0x10, 0x60, 0xEA];
        state.block_types = vec![
            BlockType::Address,
            BlockType::Address,
            BlockType::Address,
            BlockType::Address,
            BlockType::Code,
            BlockType::Code,
        ];
        // Put virtual splitter in the middle of word 1 ($1003) -> word 0 intact, word 1 excluded.
        let loc_1003 = loc(&state, Addr(0x1003));
        state.splitters.insert(loc_1003);
        state.disassemble();

        let synthetic_full_line = DisassemblyLine {
            address: Addr(0x1000),
            bytes: vec![0x04, 0x10, 0x05, 0x10],
            mnemonic: ".word".to_string(),
            operand: "$1004".to_string(),
            comment: String::new(),
            line_comment: None,
            label: None,
            opcode: None,
            show_bytes: false,
            target_address: None,
            external_label_address: None,
            is_collapsed: false,
            kind: DisassemblyLineKind::Instruction,
            file_offset: Some(0),
            region_id: None,
        };
        assert_eq!(
            state.resolve_disassembly_jump_targets(&synthetic_full_line),
            vec![
                OperandJumpTarget::new(Addr(0x1004), "$1004", Some("rts".to_string()),)
                    .with_location(Some(Location::Offset(4)))
            ]
        );

        // Mid-word splitter inside word 0 ($1001) yields zero targets.
        let loc_1001 = loc(&state, Addr(0x1001));
        state.splitters.insert(loc_1001);
        assert!(
            state
                .resolve_disassembly_jump_targets(&synthetic_full_line)
                .is_empty()
        );
    }

    #[test]
    fn core_dis_09_address_word_table_odd_trailing_and_ffff_clamp() {
        use crate::disassembler::DisassemblyLine;

        let mut state = AppState::new();
        state.set_origin(Addr(0xFFFD));
        // 3 bytes: $FFFD, $FFFE, $FFFF
        state.raw_data = vec![0x00, 0x10, 0xAA];
        state.block_types = vec![BlockType::Address; 3];
        state.disassemble();

        let lines: Vec<_> = state
            .disassembly
            .iter()
            .filter(|l| !l.bytes.is_empty())
            .collect();
        // $FFFD..=$FFFE forms 1 word ($1000), $FFFF is odd trailing byte (`.byte $aa`).
        assert_eq!(lines.len(), 2);
        assert_eq!(
            state.resolve_disassembly_jump_targets(lines[0]),
            vec![
                OperandJumpTarget::new(Addr(0x1000), "$1000", Some("(out of range)".to_string()),)
                    .with_location(Some(Location::external_base(Addr(0x1000))))
            ]
        );
        assert!(state.resolve_disassembly_jump_targets(lines[1]).is_empty());

        // Synthetic 2-byte row ending at $FFFF extracts only word 0 and clamps cleanly at $FFFF.
        let line_at_fffe = DisassemblyLine {
            address: Addr(0xFFFE),
            bytes: vec![0x00, 0x10],
            mnemonic: ".word".to_string(),
            operand: "$1000".to_string(),
            comment: String::new(),
            line_comment: None,
            label: None,
            opcode: None,
            show_bytes: false,
            target_address: None,
            external_label_address: None,
            is_collapsed: false,
            kind: DisassemblyLineKind::Instruction,
            file_offset: Some(0),
            region_id: None,
        };
        let mut fffe_state = AppState::new();
        fffe_state.set_origin(Addr(0xFFFE));
        fffe_state.raw_data = vec![0x00, 0x10];
        fffe_state.block_types = vec![BlockType::Address; 2];
        assert_eq!(
            fffe_state.resolve_disassembly_jump_targets(&line_at_fffe),
            vec![
                OperandJumpTarget::new(Addr(0x1000), "$1000", Some("(out of range)".to_string()),)
                    .with_location(Some(Location::external_base(Addr(0x1000))))
            ]
        );

        // 2-byte row starting at $FFFF must never overflow or wrap to $0000.
        let mut ffff_state = AppState::new();
        ffff_state.set_origin(Addr(0xFFFF));
        ffff_state.raw_data = vec![0x00, 0x10];
        ffff_state.block_types = vec![BlockType::Address; 2];
        let line_at_ffff = DisassemblyLine {
            address: Addr(0xFFFF),
            bytes: vec![0x00, 0x10],
            mnemonic: ".word".to_string(),
            operand: "$1000".to_string(),
            comment: String::new(),
            line_comment: None,
            label: None,
            opcode: None,
            show_bytes: false,
            target_address: None,
            external_label_address: None,
            is_collapsed: false,
            kind: DisassemblyLineKind::Instruction,
            file_offset: Some(0),
            region_id: None,
        };
        assert!(
            ffff_state
                .resolve_disassembly_jump_targets(&line_at_ffff)
                .is_empty()
        );
    }

    #[test]
    fn core_dis_10_expression_arity_mismatch_falls_back_deterministically() {
        use crate::disassembler::DisassemblyLine;

        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        // 4 bytes Address [$1008, $100A], 4 bytes LoHiAddress [lo($1008, $100A), hi($1008, $100A)],
        // 3 bytes Code: RTS ($1008), NOP ($1009), RTS ($100A)
        state.raw_data = vec![
            0x08, 0x10, 0x0A, 0x10, 0x08, 0x0A, 0x10, 0x10, 0x60, 0xEA, 0x60,
        ];
        state.block_types = vec![
            BlockType::Address,
            BlockType::Address,
            BlockType::Address,
            BlockType::Address,
            BlockType::LoHiAddress,
            BlockType::LoHiAddress,
            BlockType::LoHiAddress,
            BlockType::LoHiAddress,
            BlockType::Code,
            BlockType::Code,
            BlockType::Code,
        ];
        let loc_1005 = loc(&state, Addr(0x1005));
        let loc_1008 = loc(&state, Addr(0x1008));
        let sym_100b = sym_loc(&state, Addr(0x100B), -1, OffsetRadix::Decimal);
        state.annotations.update(loc_1005, |e| {
            e.operand_offset = Some(sym_100b);
        });
        state.labels.insert(
            loc_1008,
            vec![Label {
                name: "sub_a".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::Subroutine,
            }],
        );
        state.disassemble();

        // Address line with mismatched single operand on a 2-word line -> deterministic fallback.
        let word_mismatch = DisassemblyLine {
            address: Addr(0x1000),
            bytes: vec![0x08, 0x10, 0x0A, 0x10],
            mnemonic: ".word".to_string(),
            operand: "stale_expr_only".to_string(),
            comment: String::new(),
            line_comment: None,
            label: None,
            opcode: None,
            show_bytes: false,
            target_address: None,
            external_label_address: None,
            is_collapsed: false,
            kind: DisassemblyLineKind::Instruction,
            file_offset: Some(0),
            region_id: None,
        };
        assert_eq!(
            state.resolve_disassembly_jump_targets(&word_mismatch),
            vec![
                OperandJumpTarget::new(Addr(0x1008), "sub_a", Some("rts".to_string()))
                    .with_location(Some(Location::Offset(8))),
                OperandJumpTarget::new(Addr(0x100A), "$100a", Some("rts".to_string()))
                    .with_location(Some(Location::Offset(10))),
            ]
        );

        // Split-table lines with empty/mismatched operand -> parenthesized `<` / `>` fallback.
        let split_lo_mismatch = DisassemblyLine {
            address: Addr(0x1004),
            bytes: vec![0x08, 0x0A],
            mnemonic: ".byte".to_string(),
            operand: String::new(),
            comment: String::new(),
            line_comment: None,
            label: None,
            opcode: None,
            show_bytes: false,
            target_address: None,
            external_label_address: None,
            is_collapsed: false,
            kind: DisassemblyLineKind::Instruction,
            file_offset: Some(4),
            region_id: None,
        };
        let split_hi_mismatch = DisassemblyLine {
            address: Addr(0x1006),
            bytes: vec![0x10, 0x10],
            mnemonic: ".byte".to_string(),
            operand: "only_one".to_string(),
            comment: String::new(),
            line_comment: None,
            label: None,
            opcode: None,
            show_bytes: false,
            target_address: None,
            external_label_address: None,
            is_collapsed: false,
            kind: DisassemblyLineKind::Instruction,
            file_offset: Some(6),
            region_id: None,
        };
        assert_eq!(
            state.resolve_disassembly_jump_targets(&split_lo_mismatch),
            vec![
                OperandJumpTarget::new(Addr(0x1008), "<sub_a", Some("rts".to_string()))
                    .with_location(Some(Location::Offset(8))),
                OperandJumpTarget::new(
                    Addr(0x100B),
                    "<($100b - 1)",
                    Some("(out of range)".to_string())
                )
                .with_location(Some(Location::external_base(Addr(0x100B)))),
            ]
        );
        assert_eq!(
            state.resolve_disassembly_jump_targets(&split_hi_mismatch),
            vec![
                OperandJumpTarget::new(Addr(0x1008), ">sub_a", Some("rts".to_string()))
                    .with_location(Some(Location::Offset(8))),
                OperandJumpTarget::new(
                    Addr(0x100B),
                    ">($100b - 1)",
                    Some("(out of range)".to_string())
                )
                .with_location(Some(Location::external_base(Addr(0x100B)))),
            ]
        );
    }

    #[test]
    fn core_dis_11_lohi_address_both_halves_resolve_and_deduplicate() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        // LoHiAddress 6 bytes (3 pairs): targets [$1006, $1007, $1006]
        // Lo: [06, 07, 06], Hi: [10, 10, 10]
        // $1006: RTS (60), $1007: NOP (EA)
        state.raw_data = vec![0x06, 0x07, 0x06, 0x10, 0x10, 0x10, 0x60, 0xEA];
        state.block_types = vec![
            BlockType::LoHiAddress,
            BlockType::LoHiAddress,
            BlockType::LoHiAddress,
            BlockType::LoHiAddress,
            BlockType::LoHiAddress,
            BlockType::LoHiAddress,
            BlockType::Code,
            BlockType::Code,
        ];
        let loc_1006 = loc(&state, Addr(0x1006));
        let loc_1007 = loc(&state, Addr(0x1007));
        state.labels.insert(
            loc_1006,
            vec![Label {
                name: "fn_one".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::Subroutine,
            }],
        );
        state.labels.insert(
            loc_1007,
            vec![Label {
                name: "fn_two".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::Subroutine,
            }],
        );
        state.disassemble();

        let lo_line = state
            .disassembly
            .iter()
            .find(|l| l.address == Addr(0x1000) && !l.bytes.is_empty())
            .expect("LoHiAddress lo half");
        let hi_line = state
            .disassembly
            .iter()
            .find(|l| l.address == Addr(0x1003) && !l.bytes.is_empty())
            .expect("LoHiAddress hi half");

        assert_eq!(
            state.resolve_disassembly_jump_targets(lo_line),
            vec![
                OperandJumpTarget::new(Addr(0x1006), "<fn_one", Some("rts".to_string()))
                    .with_location(Some(Location::Offset(6))),
                OperandJumpTarget::new(Addr(0x1007), "<fn_two", Some("nop".to_string()))
                    .with_location(Some(Location::Offset(7))),
            ]
        );
        assert_eq!(
            state.resolve_disassembly_jump_targets(hi_line),
            vec![
                OperandJumpTarget::new(Addr(0x1006), ">fn_one", Some("rts".to_string()))
                    .with_location(Some(Location::Offset(6))),
                OperandJumpTarget::new(Addr(0x1007), ">fn_two", Some("nop".to_string()))
                    .with_location(Some(Location::Offset(7))),
            ]
        );
    }

    #[test]
    fn core_dis_12_hilo_address_both_halves_resolve_targets() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        // HiLoAddress 4 bytes (2 pairs): targets [$1004, $1005]
        // Hi: [10, 10], Lo: [04, 05]; $1004: RTS (60), $1005: NOP (EA)
        state.raw_data = vec![0x10, 0x10, 0x04, 0x05, 0x60, 0xEA];
        state.block_types = vec![
            BlockType::HiLoAddress,
            BlockType::HiLoAddress,
            BlockType::HiLoAddress,
            BlockType::HiLoAddress,
            BlockType::Code,
            BlockType::Code,
        ];
        state.disassemble();

        let hi_line = state
            .disassembly
            .iter()
            .find(|l| l.address == Addr(0x1000) && !l.bytes.is_empty())
            .expect("HiLoAddress hi half");
        let lo_line = state
            .disassembly
            .iter()
            .find(|l| l.address == Addr(0x1002) && !l.bytes.is_empty())
            .expect("HiLoAddress lo half");

        assert_eq!(
            state.resolve_disassembly_jump_targets(hi_line),
            vec![
                OperandJumpTarget::new(Addr(0x1004), ">$1004", Some("rts".to_string()))
                    .with_location(Some(Location::Offset(4))),
                OperandJumpTarget::new(Addr(0x1005), ">$1005", Some("nop".to_string()))
                    .with_location(Some(Location::Offset(5))),
            ]
        );
        assert_eq!(
            state.resolve_disassembly_jump_targets(lo_line),
            vec![
                OperandJumpTarget::new(Addr(0x1004), "<$1004", Some("rts".to_string()))
                    .with_location(Some(Location::Offset(4))),
                OperandJumpTarget::new(Addr(0x1005), "<$1005", Some("nop".to_string()))
                    .with_location(Some(Location::Offset(5))),
            ]
        );
    }

    #[test]
    fn core_dis_13_wrapped_split_table_across_ffff_identifies_halves() {
        use crate::disassembler::DisassemblyLine;

        // LoHiAddress spanning $FFFE, $FFFF (lo) -> $0000, $0001 (hi), followed by RTS at $0002.
        let mut state = AppState::new();
        state.set_origin(Addr(0xFFFE));
        state.raw_data = vec![0x02, 0x34, 0x00, 0x12, 0x60];
        state.block_types = vec![
            BlockType::LoHiAddress,
            BlockType::LoHiAddress,
            BlockType::LoHiAddress,
            BlockType::LoHiAddress,
            BlockType::Code,
        ];
        state.disassemble();

        let first_half = state
            .disassembly
            .iter()
            .find(|l| l.address == Addr(0xFFFE) && !l.bytes.is_empty())
            .expect("wrapped LoHi first half at $FFFE");
        let second_half = state
            .disassembly
            .iter()
            .find(|l| l.address == Addr::ZERO && !l.bytes.is_empty())
            .expect("wrapped LoHi second half at $0000");

        assert_eq!(
            state.resolve_disassembly_jump_targets(first_half),
            vec![
                OperandJumpTarget::new(Addr(0x0002), "<$0002", Some("rts".to_string()))
                    .with_location(Some(Location::Offset(4))),
                OperandJumpTarget::new(Addr(0x1234), "<$1234", Some("(out of range)".to_string()))
                    .with_location(Some(Location::external_base(Addr(0x1234)))),
            ]
        );
        assert_eq!(
            state.resolve_disassembly_jump_targets(second_half),
            vec![
                OperandJumpTarget::new(Addr(0x0002), ">$0002", Some("rts".to_string()))
                    .with_location(Some(Location::Offset(4))),
                OperandJumpTarget::new(Addr(0x1234), ">$1234", Some("(out of range)".to_string()))
                    .with_location(Some(Location::external_base(Addr(0x1234)))),
            ]
        );

        // Verify fallback `<`/`>` prefix generation also handles wrap when operand is mismatched.
        let mut first_mismatch = first_half.clone();
        first_mismatch.operand = String::new();
        let mut second_mismatch = second_half.clone();
        second_mismatch.operand = String::new();
        assert_eq!(
            state.resolve_disassembly_jump_targets(&first_mismatch),
            vec![
                OperandJumpTarget::new(Addr(0x0002), "<$0002", Some("rts".to_string()))
                    .with_location(Some(Location::Offset(4))),
                OperandJumpTarget::new(Addr(0x1234), "<$1234", Some("(out of range)".to_string()))
                    .with_location(Some(Location::external_base(Addr(0x1234)))),
            ]
        );
        assert_eq!(
            state.resolve_disassembly_jump_targets(&second_mismatch),
            vec![
                OperandJumpTarget::new(Addr(0x0002), ">$0002", Some("rts".to_string()))
                    .with_location(Some(Location::Offset(4))),
                OperandJumpTarget::new(Addr(0x1234), ">$1234", Some("(out of range)".to_string()))
                    .with_location(Some(Location::external_base(Addr(0x1234)))),
            ]
        );

        // Also check HiLoAddress wrap with swapped halves (`>` at $FFFE, `<` at $0000).
        let mut hilo_state = AppState::new();
        hilo_state.set_origin(Addr(0xFFFE));
        hilo_state.raw_data = vec![0x00, 0x12, 0x02, 0x34, 0x60];
        hilo_state.block_types = vec![
            BlockType::HiLoAddress,
            BlockType::HiLoAddress,
            BlockType::HiLoAddress,
            BlockType::HiLoAddress,
            BlockType::Code,
        ];
        let hilo_first = DisassemblyLine {
            address: Addr(0xFFFE),
            bytes: vec![0x00, 0x12],
            mnemonic: ".byte".to_string(),
            operand: String::new(),
            comment: String::new(),
            line_comment: None,
            label: None,
            opcode: None,
            show_bytes: false,
            target_address: None,
            external_label_address: None,
            is_collapsed: false,
            kind: DisassemblyLineKind::Instruction,
            file_offset: Some(0),
            region_id: None,
        };
        let hilo_second = DisassemblyLine {
            address: Addr::ZERO,
            bytes: vec![0x02, 0x34],
            mnemonic: ".byte".to_string(),
            operand: String::new(),
            comment: String::new(),
            line_comment: None,
            label: None,
            opcode: None,
            show_bytes: false,
            target_address: None,
            external_label_address: None,
            is_collapsed: false,
            kind: DisassemblyLineKind::Instruction,
            file_offset: Some(2),
            region_id: None,
        };
        assert_eq!(
            hilo_state.resolve_disassembly_jump_targets(&hilo_first),
            vec![
                OperandJumpTarget::new(Addr(0x0002), ">$0002", Some("(out of range)".to_string()))
                    .with_location(Some(Location::Offset(4))),
                OperandJumpTarget::new(Addr(0x1234), ">$1234", Some("(out of range)".to_string()))
                    .with_location(Some(Location::external_base(Addr(0x1234)))),
            ]
        );
        assert_eq!(
            hilo_state.resolve_disassembly_jump_targets(&hilo_second),
            vec![
                OperandJumpTarget::new(Addr(0x0002), "<$0002", Some("(out of range)".to_string()))
                    .with_location(Some(Location::Offset(4))),
                OperandJumpTarget::new(Addr(0x1234), "<$1234", Some("(out of range)".to_string()))
                    .with_location(Some(Location::external_base(Addr(0x1234)))),
            ]
        );
    }

    #[test]
    fn core_dis_14_collapsed_line_returns_empty() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        state.raw_data = vec![0x20, 0x34, 0x12, 0x04, 0x10, 0x60];
        state.block_types = vec![
            BlockType::Code,
            BlockType::Code,
            BlockType::Code,
            BlockType::Address,
            BlockType::Address,
            BlockType::Code,
        ];
        state.collapsed_blocks = vec![(0, 4)];
        state.disassemble();

        let collapsed_line = state
            .disassembly
            .iter()
            .find(|l| l.is_collapsed)
            .expect("collapsed summary line");
        assert!(
            state
                .resolve_disassembly_jump_targets(collapsed_line)
                .is_empty()
        );

        // Even a synthetic line carrying `opcode` + `bytes` returns empty when `is_collapsed == true`.
        let mut collapsed_with_opcode = collapsed_line.clone();
        collapsed_with_opcode.bytes = vec![0x20, 0x34, 0x12];
        collapsed_with_opcode.opcode = cpu::opcodes()[0x20].clone();
        assert!(
            state
                .resolve_disassembly_jump_targets(&collapsed_with_opcode)
                .is_empty()
        );
    }

    #[test]
    fn core_dis_15_non_navigable_rows_return_empty_and_external_file_equate_resolves() {
        use crate::disassembler::DisassemblyLine;

        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        state.settings.all_labels = true;
        // Build blocks of every non-navigable kind plus JSR $FFD2 for a plain external equate.
        state.raw_data = vec![
            0x20, 0xD2, 0xFF, // $1000..=$1002: Code JSR $FFD2
            0x01, 0x02, // $1003..=$1004: DataByte
            0x34, 0x12, // $1005..=$1006: DataWord
            0x41, 0x42, // $1007..=$1008: PetsciiText
            0x01, 0x02, // $1009..=$100A: ScreencodeText
            0x00, 0x10, // $100B..=$100C: LoHiWord
            0x10, 0x00, // $100D..=$100E: HiLoWord
            0xAA, 0xBB, // $100F..=$1010: ExternalFile
            0xCC, // $1011: Undefined
        ];
        state.block_types = vec![
            BlockType::Code,
            BlockType::Code,
            BlockType::Code,
            BlockType::DataByte,
            BlockType::DataByte,
            BlockType::DataWord,
            BlockType::DataWord,
            BlockType::PetsciiText,
            BlockType::PetsciiText,
            BlockType::ScreencodeText,
            BlockType::ScreencodeText,
            BlockType::LoHiWord,
            BlockType::LoHiWord,
            BlockType::HiLoWord,
            BlockType::HiLoWord,
            BlockType::ExternalFile,
            BlockType::ExternalFile,
            BlockType::Undefined,
        ];
        let loc_ffd2 = loc(&state, Addr(0xFFD2));
        let loc_100f = loc(&state, Addr(0x100F));
        state.labels.insert(
            loc_ffd2,
            vec![Label {
                name: "CHROUT".to_string(),
                kind: LabelKind::System,
                label_type: LabelType::Predefined,
            }],
        );
        state.labels.insert(
            loc_100f,
            vec![Label {
                name: "music_init".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::UserDefined,
            }],
        );
        state.disassemble();

        // Header/spacer lines
        let header_line = DisassemblyLine {
            address: Addr::ZERO,
            bytes: Vec::new(),
            mnemonic: "; header".to_string(),
            operand: String::new(),
            comment: String::new(),
            line_comment: None,
            label: None,
            opcode: None,
            show_bytes: false,
            target_address: None,
            external_label_address: None,
            is_collapsed: false,
            kind: DisassemblyLineKind::HeaderComment,
            file_offset: None,
            region_id: None,
        };
        assert!(
            state
                .resolve_disassembly_jump_targets(&header_line)
                .is_empty()
        );

        // Plain external equate `CHROUT = $ffd2` returns empty.
        let chrout_equate = state
            .disassembly
            .iter()
            .find(|l| l.external_label_address == Some(Addr(0xFFD2)))
            .expect("CHROUT external equate");
        assert!(
            state
                .resolve_disassembly_jump_targets(chrout_equate)
                .is_empty()
        );

        // ExternalFile equate `music_init = $100f` navigates to `$100F` body row and preserves
        // the equate `mnemonic` string as `operand_expr` (Design Doc Stage 2b).
        let ext_file_equate = state
            .disassembly
            .iter()
            .find(|l| l.external_label_address == Some(Addr(0x100F)))
            .expect("ExternalFile equate");
        let ext_targets = state.resolve_disassembly_jump_targets(ext_file_equate);
        assert_eq!(ext_targets.len(), 1);
        assert_eq!(ext_targets[0].target_address, Addr(0x100F));
        assert_eq!(ext_targets[0].operand_expr, ext_file_equate.mnemonic.trim());

        // Tier 2 redirected ExternalEquate (`ext_0fff = $0fff` -> `$1000 - 1`) resolves to `$1000`
        // while preserving `line.mnemonic.trim()` as `operand_expr`.
        let mut ext_redirect_state = AppState::new();
        ext_redirect_state.set_origin(Addr(0x1000));
        ext_redirect_state.raw_data = vec![0x60];
        ext_redirect_state.block_types = vec![BlockType::Code];
        let loc_0fff = loc(&ext_redirect_state, Addr(0x0FFF));
        let sym_1000 = sym_loc(&ext_redirect_state, Addr(0x1000), -1, OffsetRadix::Decimal);
        ext_redirect_state.annotations.update(loc_0fff, |e| {
            e.address_offset = Some(sym_1000);
        });
        ext_redirect_state.disassembly = vec![
            DisassemblyLine {
                address: Addr(0x0FFF),
                bytes: Vec::new(),
                mnemonic: "ext_0fff = $0fff".to_string(),
                operand: String::new(),
                comment: String::new(),
                line_comment: None,
                label: None,
                opcode: None,
                show_bytes: true,
                target_address: None,
                external_label_address: Some(Addr(0x0FFF)),
                is_collapsed: false,
                kind: DisassemblyLineKind::ExternalEquate(Addr(0x0FFF)),
                file_offset: None,
                region_id: None,
            },
            DisassemblyLine {
                address: Addr(0x1000),
                bytes: vec![0x60],
                mnemonic: "rts".to_string(),
                operand: String::new(),
                comment: String::new(),
                line_comment: None,
                label: None,
                opcode: cpu::opcodes()[0x60].clone(),
                show_bytes: true,
                target_address: None,
                external_label_address: None,
                is_collapsed: false,
                kind: DisassemblyLineKind::Instruction,
                file_offset: Some(0),
                region_id: None,
            },
        ];
        assert_eq!(
            ext_redirect_state.resolve_disassembly_jump_targets(&ext_redirect_state.disassembly[0]),
            vec![
                OperandJumpTarget::new(Addr(0x1000), "ext_0fff = $0fff", Some("rts".to_string()),)
                    .with_location(Some(Location::Offset(0)))
            ]
        );

        // Every non-navigable body block type returns empty.
        for addr in [
            Addr(0x1003), // DataByte
            Addr(0x1005), // DataWord
            Addr(0x1007), // PetsciiText
            Addr(0x1009), // ScreencodeText
            Addr(0x100B), // LoHiWord
            Addr(0x100D), // HiLoWord
            Addr(0x100F), // ExternalFile body row
            Addr(0x1011), // Undefined
        ] {
            let line = state
                .disassembly
                .iter()
                .find(|l| {
                    l.address == addr && l.external_label_address.is_none() && !l.bytes.is_empty()
                })
                .expect("body line for block type");
            assert!(
                state.resolve_disassembly_jump_targets(line).is_empty(),
                "Expected no jump targets for line at {addr}"
            );
        }
    }

    #[test]
    fn core_dis_16_target_preview_edge_cases() {
        use crate::disassembler::DisassemblyLine;

        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        // Body rows covering empty mnemonic (no label), empty mnemonic (with label), normal instruction,
        // and an external equate row for `$FFD2`.
        state.raw_data = vec![0xEA, 0xEA, 0x60];
        state.block_types = vec![BlockType::Code; 3];
        state.disassembly = vec![
            DisassemblyLine {
                address: Addr(0xFFD2),
                bytes: Vec::new(),
                mnemonic: "CHROUT = $ffd2".to_string(),
                operand: String::new(),
                comment: String::new(),
                line_comment: None,
                label: None,
                opcode: None,
                show_bytes: true,
                target_address: None,
                external_label_address: Some(Addr(0xFFD2)),
                is_collapsed: false,
                kind: DisassemblyLineKind::ExternalEquate(Addr(0xFFD2)),
                file_offset: None,
                region_id: None,
            },
            DisassemblyLine {
                address: Addr(0x1000),
                bytes: vec![0xEA],
                mnemonic: String::new(),
                operand: String::new(),
                comment: String::new(),
                line_comment: None,
                label: None,
                opcode: None,
                show_bytes: false,
                target_address: None,
                external_label_address: None,
                is_collapsed: false,
                kind: DisassemblyLineKind::Instruction,
                file_offset: Some(0),
                region_id: None,
            },
            DisassemblyLine {
                address: Addr(0x1001),
                bytes: vec![0xEA],
                mnemonic: String::new(),
                operand: String::new(),
                comment: String::new(),
                line_comment: None,
                label: Some("only_label".to_string()),
                opcode: None,
                show_bytes: false,
                target_address: None,
                external_label_address: None,
                is_collapsed: false,
                kind: DisassemblyLineKind::Instruction,
                file_offset: Some(1),
                region_id: None,
            },
            DisassemblyLine {
                address: Addr(0x1002),
                bytes: vec![0x60],
                mnemonic: "rts".to_string(),
                operand: String::new(),
                comment: String::new(),
                line_comment: None,
                label: None,
                opcode: cpu::opcodes()[0x60].clone(),
                show_bytes: true,
                target_address: None,
                external_label_address: None,
                is_collapsed: false,
                kind: DisassemblyLineKind::Instruction,
                file_offset: Some(2),
                region_id: None,
            },
        ];

        let jmp_line = |target: Addr| DisassemblyLine {
            address: Addr(0x1000),
            bytes: vec![0x20, (target.0 & 0xFF) as u8, (target.0 >> 8) as u8],
            mnemonic: "jsr".to_string(),
            operand: format!("${target:04x}"),
            comment: String::new(),
            line_comment: None,
            label: None,
            opcode: cpu::opcodes()[0x20].clone(),
            show_bytes: true,
            target_address: Some(target),
            external_label_address: None,
            is_collapsed: false,
            kind: DisassemblyLineKind::Instruction,
            file_offset: Some(0),
            region_id: None,
        };

        // 1. In-range with empty mnemonic & no label -> `None`.
        assert_eq!(
            state.resolve_disassembly_jump_targets(&jmp_line(Addr(0x1000)))[0].target_preview,
            None
        );
        // 2. In-range with empty mnemonic & non-empty label -> falls back to `label`.
        assert_eq!(
            state.resolve_disassembly_jump_targets(&jmp_line(Addr(0x1001)))[0].target_preview,
            Some("only_label".to_string())
        );
        // 3. In-range instruction with empty operand -> `"rts"`.
        assert_eq!(
            state.resolve_disassembly_jump_targets(&jmp_line(Addr(0x1002)))[0].target_preview,
            Some("rts".to_string())
        );
        // 4. External equate line -> trimmed mnemonic `"CHROUT = $ffd2"`.
        assert_eq!(
            state.resolve_disassembly_jump_targets(&jmp_line(Addr(0xFFD2)))[0].target_preview,
            Some("CHROUT = $ffd2".to_string())
        );
    }

    #[test]
    fn core_dis_extra_02_03_04_identical_reverse_and_tier2_word_table() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        // Layout:
        // $1000..=$1005: .word idle, idle, idle ($1020 x3) -> len == 1
        // $1006..=$1009: .word sub, (sub - 1) ($1030, $102F where $1008 has Tier 1 sub - 1) -> keeps "sub"
        // $100A..=$100D: .word (sub - 1), sub ($102F Tier 1, $1030) -> keeps "(sub - 1)" / "sub - 1"
        // $100E..=$1011: .word (sub - 1), struct_field ($102F Tier 1 -> $1030, $103A Tier 2 struct_base + 2 -> $1038)
        let mut raw = vec![
            0x20, 0x10, 0x20, 0x10, 0x20, 0x10, // $1000..=$1005
            0x30, 0x10, 0x2F, 0x10, // $1006..=$1009
            0x2F, 0x10, 0x30, 0x10, // $100A..=$100D
            0x2F, 0x10, 0x3A, 0x10, // $100E..=$1011
        ];
        // Pad $1012..=$103A with NOPs and put RTS at $1020, LDA #$01 at $1030, RTS at $1038
        raw.resize(0x3B, 0xEA);
        raw[0x20] = 0x60; // $1020: RTS
        raw[0x30] = 0xA9; // $1030: LDA #$01
        raw[0x31] = 0x01;
        raw[0x38] = 0x60; // $1038: RTS
        state.raw_data = raw;

        state.block_types = vec![BlockType::Code; state.raw_data.len()];
        for b in &mut state.block_types[0..0x12] {
            *b = BlockType::Address;
        }
        // Split each table onto its own line using virtual splitters so every case is tested independently.
        for addr in [0x1006, 0x100A, 0x100E] {
            let split_loc = loc(&state, Addr(addr));
            state.splitters.insert(split_loc);
        }

        let tier1_sub = Some(sym_loc(&state, Addr(0x1030), -1, OffsetRadix::Decimal));
        for addr in [0x1008, 0x100A, 0x100E] {
            let entry_loc = loc(&state, Addr(addr));
            state.annotations.update(entry_loc, |e| {
                e.operand_offset = tier1_sub;
            });
        }
        let loc_103a = loc(&state, Addr(0x103A));
        let sym_1038 = sym_loc(&state, Addr(0x1038), 2, OffsetRadix::Decimal);
        state.annotations.update(loc_103a, |e| {
            e.address_offset = Some(sym_1038);
        });

        for (addr, name) in [
            (Addr(0x1020), "idle"),
            (Addr(0x1030), "sub"),
            (Addr(0x1038), "struct_base"),
        ] {
            let lbl_loc = loc(&state, addr);
            state.labels.insert(
                lbl_loc,
                vec![Label {
                    name: name.to_string(),
                    kind: LabelKind::User,
                    label_type: LabelType::Subroutine,
                }],
            );
        }
        state.disassemble();

        let line_at = |addr: Addr| {
            state
                .disassembly
                .iter()
                .find(|l| l.address == addr && !l.bytes.is_empty())
                .expect("table line")
        };

        // 1. All-identical `.word idle, idle, idle` collapses to 1 target.
        assert_eq!(
            state.resolve_disassembly_jump_targets(line_at(Addr(0x1000))),
            vec![
                OperandJumpTarget::new(Addr(0x1020), "idle", Some("rts".to_string()),)
                    .with_location(Some(Location::Offset(0x20)))
            ]
        );

        // 2. `.word sub, (sub - 1)` keeps leftmost `"sub"`.
        assert_eq!(
            state.resolve_disassembly_jump_targets(line_at(Addr(0x1006))),
            vec![
                OperandJumpTarget::new(Addr(0x1030), "sub", Some("lda #$01".to_string()),)
                    .with_location(Some(Location::Offset(0x30)))
            ]
        );

        // 3. `.word (sub - 1), sub` keeps leftmost `"sub - 1"`.
        assert_eq!(
            state.resolve_disassembly_jump_targets(line_at(Addr(0x100A))),
            vec![
                OperandJumpTarget::new(Addr(0x1030), "sub - 1", Some("lda #$01".to_string()),)
                    .with_location(Some(Location::Offset(0x30)))
            ]
        );

        // 4. Tier 1 `sub - 1` ($1030) + Tier 2 `struct_base + 2` ($1038).
        assert_eq!(
            state.resolve_disassembly_jump_targets(line_at(Addr(0x100E))),
            vec![
                OperandJumpTarget::new(Addr(0x1030), "sub - 1", Some("lda #$01".to_string()))
                    .with_location(Some(Location::Offset(0x30))),
                OperandJumpTarget::new(Addr(0x1038), "struct_base + 2", Some("rts".to_string()))
                    .with_location(Some(Location::Offset(0x38))),
            ]
        );
    }

    #[test]
    fn core_dis_08_wrapped_multiline_split_tables_lohi_and_hilo() {
        // Pre-Implementation Guidance §2.1 & CORE-DIS-08:
        // `pair_count = 6`, `addresses_per_line = 5` produces 4 lines:
        // L0 (first half, 5B), L1 (first half, 1B), L2 (second half, 5B), L3 (second half, 1B).
        // On L2, `line.address` is `hi_start + 0`, while entry `k = 4` has `second_pair_addr = hi_start + 4`,
        // so `line.address < second_pair_addr` even though L2 IS in the second half.
        let targets = [
            Addr(0x2000),
            Addr(0x2100),
            Addr(0x2200),
            Addr(0x2300),
            Addr(0x2400),
            Addr(0x2500),
        ];

        for (block_type, lo_first) in [
            (BlockType::LoHiAddress, true),
            (BlockType::HiLoAddress, false),
        ] {
            let mut state = AppState::new();
            state.set_origin(Addr(0x1000));
            state.settings.addresses_per_line = 5;
            state.raw_data = if lo_first {
                let mut v: Vec<u8> = targets.iter().map(|a| (a.0 & 0xFF) as u8).collect();
                v.extend(targets.iter().map(|a| (a.0 >> 8) as u8));
                v
            } else {
                let mut v: Vec<u8> = targets.iter().map(|a| (a.0 >> 8) as u8).collect();
                v.extend(targets.iter().map(|a| (a.0 & 0xFF) as u8));
                v
            };
            state.block_types = vec![block_type; 12];
            state.disassemble();

            let lines: Vec<_> = state
                .disassembly
                .iter()
                .filter(|l| !l.bytes.is_empty())
                .collect();
            assert_eq!(
                lines.len(),
                4,
                "expected 4 split-table lines for {block_type:?}"
            );
            assert_eq!(lines[0].bytes.len(), 5);
            assert_eq!(lines[1].bytes.len(), 1);
            assert_eq!(lines[2].bytes.len(), 5);
            assert_eq!(lines[3].bytes.len(), 1);

            let first_prefix = if lo_first { '<' } else { '>' };
            let second_prefix = if lo_first { '>' } else { '<' };

            // Assert `k = 4` on L2 indeed satisfies `line.address < second_pair_addr`.
            let k4_addr = lines[2].address.wrapping_add(4);
            assert!(lines[2].address < k4_addr);

            let check_four_lines = |test_lines: &[&DisassemblyLine]| {
                let t0 = state.resolve_disassembly_jump_targets(test_lines[0]);
                assert_eq!(t0.len(), 5);
                for (i, t) in t0.iter().enumerate() {
                    assert_eq!(t.target_address, targets[i]);
                    assert!(
                        t.operand_expr.starts_with(first_prefix),
                        "L0[{i}] expected `{first_prefix}`, got `{}`",
                        t.operand_expr
                    );
                }

                let t1 = state.resolve_disassembly_jump_targets(test_lines[1]);
                assert_eq!(t1.len(), 1);
                assert_eq!(t1[0].target_address, targets[5]);
                assert!(t1[0].operand_expr.starts_with(first_prefix));

                let t2 = state.resolve_disassembly_jump_targets(test_lines[2]);
                assert_eq!(t2.len(), 5);
                for (i, t) in t2.iter().enumerate() {
                    assert_eq!(t.target_address, targets[i]);
                    assert!(
                        t.operand_expr.starts_with(second_prefix),
                        "L2[{i}] expected `{second_prefix}`, got `{}`",
                        t.operand_expr
                    );
                }

                let t3 = state.resolve_disassembly_jump_targets(test_lines[3]);
                assert_eq!(t3.len(), 1);
                assert_eq!(t3[0].target_address, targets[5]);
                assert!(t3[0].operand_expr.starts_with(second_prefix));
            };

            // 1. Disassembled lines.
            check_four_lines(&lines);

            // 2. Synthetic arity-mismatched operands forcing fallback prefix generation.
            let mut mismatched: Vec<_> = lines.iter().map(|&l| l.clone()).collect();
            for l in &mut mismatched {
                l.operand = "mismatched_only_one".to_string();
            }
            // Also force empty operand on L1 and L3 (`len == 1`) so fallback branch runs for 1-byte tails too.
            mismatched[1].operand.clear();
            mismatched[3].operand.clear();
            let mismatched_refs: Vec<_> = mismatched.iter().collect();
            check_four_lines(&mismatched_refs);
        }
    }

    #[test]
    fn core_dis_09_wrapped_word_table_across_addresses_per_line() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        state.settings.addresses_per_line = 5;
        // 6 `.word` entries (12 bytes): $2000..=$2500
        state.raw_data = vec![
            0x00, 0x20, 0x00, 0x21, 0x00, 0x22, 0x00, 0x23, 0x00, 0x24, 0x00, 0x25,
        ];
        state.block_types = vec![BlockType::Address; 12];
        state.disassemble();

        let lines: Vec<_> = state
            .disassembly
            .iter()
            .filter(|l| !l.bytes.is_empty())
            .collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].bytes.len(), 10);
        assert_eq!(lines[1].bytes.len(), 2);

        let line0_targets = state.resolve_disassembly_jump_targets(lines[0]);
        assert_eq!(line0_targets.len(), 5);
        assert_eq!(
            line0_targets
                .iter()
                .map(|t| t.target_address)
                .collect::<Vec<_>>(),
            vec![
                Addr(0x2000),
                Addr(0x2100),
                Addr(0x2200),
                Addr(0x2300),
                Addr(0x2400),
            ]
        );

        let line1_targets = state.resolve_disassembly_jump_targets(lines[1]);
        assert_eq!(line1_targets.len(), 1);
        assert_eq!(line1_targets[0].target_address, Addr(0x2500));
    }

    #[test]
    fn core_dis_11_odd_trailing_orphan_byte_on_split_tables() {
        for block_type in [BlockType::LoHiAddress, BlockType::HiLoAddress] {
            // 1-byte split table (`pair_count == 0`) -> single orphan row returning empty `Vec`.
            let mut single = AppState::new();
            single.set_origin(Addr(0x1000));
            single.raw_data = vec![0x42];
            single.block_types = vec![block_type];
            single.disassemble();
            let single_line = single
                .disassembly
                .iter()
                .find(|l| !l.bytes.is_empty())
                .expect("1-byte orphan line");
            assert!(
                single
                    .resolve_disassembly_jump_targets(single_line)
                    .is_empty()
            );

            // 5-byte split table -> 2 pairs (`L0`, `L1` each yield 2 targets) + 1 orphan byte returning empty `Vec`.
            let mut five = AppState::new();
            five.set_origin(Addr(0x1000));
            five.raw_data = vec![0x00, 0x01, 0x20, 0x21, 0x99];
            five.block_types = vec![block_type; 5];
            five.disassemble();
            let lines: Vec<_> = five
                .disassembly
                .iter()
                .filter(|l| !l.bytes.is_empty())
                .collect();
            assert_eq!(lines.len(), 3);
            assert_eq!(five.resolve_disassembly_jump_targets(lines[0]).len(), 2);
            assert_eq!(five.resolve_disassembly_jump_targets(lines[1]).len(), 2);
            assert!(five.resolve_disassembly_jump_targets(lines[2]).is_empty());
        }
    }

    #[test]
    fn core_dis_14_whitespace_no_space_arity_and_code_commas() {
        use crate::disassembler::DisassemblyLine;

        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        // $1000..=$1003: `.word` [$2000, $2010]
        // $1004..=$1005: `LDA ($FB),Y` (B1 FB)
        // $1006..=$1008: `LDA $102F,X` (BD 2F 10)
        state.raw_data = vec![0x00, 0x20, 0x10, 0x20, 0xB1, 0xFB, 0xBD, 0x2F, 0x10];
        state.block_types = vec![
            BlockType::Address,
            BlockType::Address,
            BlockType::Address,
            BlockType::Address,
            BlockType::Code,
            BlockType::Code,
            BlockType::Code,
            BlockType::Code,
            BlockType::Code,
        ];
        state.disassemble();

        // (a) Whitespace-padded operand trims each part cleanly.
        let padded_line = DisassemblyLine {
            address: Addr(0x1000),
            bytes: vec![0x00, 0x20, 0x10, 0x20],
            mnemonic: ".word".to_string(),
            operand: "  alpha,   beta  ".to_string(),
            comment: String::new(),
            line_comment: None,
            label: None,
            opcode: None,
            show_bytes: false,
            target_address: None,
            external_label_address: None,
            is_collapsed: false,
            kind: DisassemblyLineKind::Instruction,
            file_offset: Some(0),
            region_id: None,
        };
        assert_eq!(
            state.resolve_disassembly_jump_targets(&padded_line),
            vec![
                OperandJumpTarget::new(Addr(0x2000), "alpha", Some("(out of range)".to_string()))
                    .with_location(Some(Location::external_base(Addr(0x2000)))),
                OperandJumpTarget::new(Addr(0x2010), "beta", Some("(out of range)".to_string()))
                    .with_location(Some(Location::external_base(Addr(0x2010)))),
            ]
        );

        // (b) No-space `"alpha,beta"` -> arity `1 != 2` -> falls back deterministically to hex lookup.
        let no_space_line = DisassemblyLine {
            operand: "alpha,beta".to_string(),
            ..padded_line
        };
        assert_eq!(
            state.resolve_disassembly_jump_targets(&no_space_line),
            vec![
                OperandJumpTarget::new(Addr(0x2000), "$2000", Some("(out of range)".to_string()))
                    .with_location(Some(Location::external_base(Addr(0x2000)))),
                OperandJumpTarget::new(Addr(0x2010), "$2010", Some("(out of range)".to_string()))
                    .with_location(Some(Location::external_base(Addr(0x2010)))),
            ]
        );

        // (c) `Code` with `", "` (for example synthetic `($FB), Y` or `$102F, X`) is NEVER split.
        let ind_y = DisassemblyLine {
            address: Addr(0x1004),
            bytes: vec![0xB1, 0xFB],
            mnemonic: "lda".to_string(),
            operand: "($FB), Y".to_string(),
            comment: String::new(),
            line_comment: None,
            label: None,
            opcode: cpu::opcodes()[0xB1].clone(),
            show_bytes: true,
            target_address: Some(Addr(0x00FB)),
            external_label_address: None,
            is_collapsed: false,
            kind: DisassemblyLineKind::Instruction,
            file_offset: Some(4),
            region_id: None,
        };
        assert_eq!(
            state.resolve_disassembly_jump_targets(&ind_y),
            vec![
                OperandJumpTarget::new(
                    Addr(0x00FB),
                    "($FB), Y",
                    Some("(out of range)".to_string()),
                )
                .with_location(Some(Location::external_base(Addr(0x00FB))))
            ]
        );

        let abs_x = DisassemblyLine {
            address: Addr(0x1006),
            bytes: vec![0xBD, 0x2F, 0x10],
            mnemonic: "lda".to_string(),
            operand: "$102F, X".to_string(),
            comment: String::new(),
            line_comment: None,
            label: None,
            opcode: cpu::opcodes()[0xBD].clone(),
            show_bytes: true,
            target_address: Some(Addr(0x102F)),
            external_label_address: None,
            is_collapsed: false,
            kind: DisassemblyLineKind::Instruction,
            file_offset: Some(6),
            region_id: None,
        };
        assert_eq!(
            state.resolve_disassembly_jump_targets(&abs_x),
            vec![
                OperandJumpTarget::new(
                    Addr(0x102F),
                    "$102F, X",
                    Some("(out of range)".to_string()),
                )
                .with_location(Some(Location::external_base(Addr(0x102F))))
            ]
        );
    }

    #[test]
    fn core_dis_15_utf8_preview_and_all_four_assemblers() {
        // Part 1: multi-byte UTF-8 label in out-of-range and in-range `target_preview` renders without panic.
        let mut utf8_state = AppState::new();
        utf8_state.set_origin(Addr(0x1000));
        utf8_state.raw_data = vec![0x00, 0x20, 0x04, 0x10, 0xEA]; // .word $2000, $1004; $1004: NOP
        utf8_state.block_types = vec![
            BlockType::Address,
            BlockType::Address,
            BlockType::Address,
            BlockType::Address,
            BlockType::Code,
        ];
        let loc_2000 = loc(&utf8_state, Addr(0x2000));
        let loc_1004 = loc(&utf8_state, Addr(0x1004));
        utf8_state.labels.insert(
            loc_2000,
            vec![Label {
                name: "rocket_🚀_café".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::Subroutine,
            }],
        );
        utf8_state.annotations.update(loc_1004, |e| {
            e.user_side_comment = Some("🚀 café — loop".to_string());
        });
        utf8_state.disassemble();
        let word_line = utf8_state
            .disassembly
            .iter()
            .find(|l| l.address == Addr(0x1000) && !l.bytes.is_empty())
            .expect("utf8 .word line");
        let utf8_targets = utf8_state.resolve_disassembly_jump_targets(word_line);
        assert_eq!(utf8_targets.len(), 2);
        assert_eq!(
            utf8_targets[0].target_preview.as_deref(),
            Some("rocket_🚀_café (out of range)")
        );
        assert_eq!(utf8_targets[1].target_preview.as_deref(), Some("nop"));

        // Part 2: all 4 Assembler variants preserve local/scoped `operand_expr` syntax on `.word`.
        for assembler in [
            Assembler::Tass64,
            Assembler::Acme,
            Assembler::Ca65,
            Assembler::Kick,
        ] {
            let mut asm_state = AppState::new();
            asm_state.set_origin(Addr(0x1000));
            asm_state.settings.assembler = assembler;
            // $1000..=$1005: `.word local_tgt, scoped_tgt, $2000`
            // $1006: NOP (local inside scope_a), $1007..=$1008: scope_b ($1007: RTS, $1008: NOP)
            asm_state.raw_data = vec![0x06, 0x10, 0x08, 0x10, 0x00, 0x20, 0xEA, 0x60, 0xEA];
            asm_state.block_types = vec![
                BlockType::Address,
                BlockType::Address,
                BlockType::Address,
                BlockType::Address,
                BlockType::Address,
                BlockType::Address,
                BlockType::Code,
                BlockType::Code,
                BlockType::Code,
            ];
            let loc_1000 = loc(&asm_state, Addr(0x1000));
            let loc_1006 = loc(&asm_state, Addr(0x1006));
            let loc_1007 = loc(&asm_state, Addr(0x1007));
            let loc_1008 = loc(&asm_state, Addr(0x1008));
            asm_state.annotations.update(loc_1000, |e| {
                e.scope = Some(6);
            });
            asm_state.annotations.update(loc_1007, |e| {
                e.scope = Some(8);
            });
            asm_state.labels.insert(
                loc_1000,
                vec![Label {
                    name: "outer_a".to_string(),
                    kind: LabelKind::User,
                    label_type: LabelType::UserDefined,
                }],
            );
            asm_state.labels.insert(
                loc_1006,
                vec![Label {
                    name: "local_in_a".to_string(),
                    kind: LabelKind::User,
                    label_type: LabelType::LocalUserDefined,
                }],
            );
            asm_state.labels.insert(
                loc_1007,
                vec![Label {
                    name: "scope_b".to_string(),
                    kind: LabelKind::User,
                    label_type: LabelType::Subroutine,
                }],
            );
            asm_state.labels.insert(
                loc_1008,
                vec![Label {
                    name: "inner_b".to_string(),
                    kind: LabelKind::User,
                    label_type: LabelType::LocalUserDefined,
                }],
            );
            asm_state.disassemble();

            let asm_word = asm_state
                .disassembly
                .iter()
                .find(|l| l.address == Addr(0x1000) && !l.bytes.is_empty())
                .expect(".word line");
            let expected_exprs: Vec<String> = asm_word
                .operand
                .split(", ")
                .map(|s| s.trim().to_string())
                .collect();
            let resolved = asm_state.resolve_disassembly_jump_targets(asm_word);
            assert_eq!(resolved.len(), 3, "assembler {assembler:?}");
            assert_eq!(
                resolved
                    .iter()
                    .map(|t| t.operand_expr.clone())
                    .collect::<Vec<_>>(),
                expected_exprs,
                "operand_expr mismatch under {assembler:?}"
            );
            assert_eq!(resolved[2].operand_expr, "$2000");
        }
    }

    #[test]
    fn core_dis_16_real_disassemble_zero_enum_preamble_collapsed_and_body() {
        use std::collections::BTreeMap;

        let setup_enum_and_external = |state: &mut AppState| {
            state.set_origin(Addr::ZERO);
            state.settings.all_labels = true;
            // $0000: LDA #$00 (enum Colors), $0002: STA $D020 (external), $0005: RTS
            state.raw_data = vec![0xA9, 0x00, 0x8D, 0x20, 0xD0, 0x60];
            state.block_types = vec![BlockType::Code; state.raw_data.len()];
            let mut variants = BTreeMap::new();
            variants.insert(0, "BLACK".to_string());
            state.enums.insert(
                "Colors".to_string(),
                EnumDefinition {
                    name: "Colors".to_string(),
                    description: None,
                    variants,
                    source_file: None,
                },
            );
            let loc_zero = loc(state, Addr::ZERO);
            let loc_d020 = loc(state, Addr(0xD020));
            state.annotations.update(loc_zero, |e| {
                e.enum_usage = Some("Colors".to_string());
            });
            state.labels.insert(
                loc_d020,
                vec![Label {
                    name: "VIC_BORDER".to_string(),
                    kind: LabelKind::User,
                    label_type: LabelType::AbsoluteAddress,
                }],
            );
        };

        // (a) `(0, 2)` collapsed at `$0000` with `all_labels = true` and active enum preamble.
        let mut collapsed_state = AppState::new();
        setup_enum_and_external(&mut collapsed_state);
        collapsed_state.collapsed_blocks.push((0, 2));
        collapsed_state.disassemble();

        assert!(
            collapsed_state
                .disassembly
                .first()
                .is_some_and(|l| l.address == Addr::ZERO && l.bytes.is_empty()),
            "expected real enum/equate header preamble at index 0"
        );
        let collapsed_idx = collapsed_state
            .line_index_containing_address(Addr::ZERO)
            .expect("collapsed $0000 index");
        assert!(collapsed_state.disassembly[collapsed_idx].is_collapsed);
        assert_eq!(
            collapsed_state.disassembly[collapsed_idx].address,
            Addr::ZERO
        );

        // (b) Non-collapsed `$0000` instruction preceded by `{splitter}` and scope at `$0000`.
        let mut body_state = AppState::new();
        setup_enum_and_external(&mut body_state);
        let body_zero = loc(&body_state, Addr::ZERO);
        body_state.splitters.insert(body_zero);
        body_state.annotations.update(body_zero, |e| {
            e.scope = Some(5);
        });
        body_state.labels.insert(
            body_zero,
            vec![Label {
                name: "zp_entry".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::Subroutine,
            }],
        );
        body_state.disassemble();

        let body_idx = body_state
            .line_index_containing_address(Addr::ZERO)
            .expect("body $0000 index");
        let line = &body_state.disassembly[body_idx];
        assert!(!line.bytes.is_empty());
        assert!(line.external_label_address.is_none());
        assert_eq!(line.address, Addr::ZERO);
    }

    #[test]
    fn test_collapsed_block_and_jump_resolution_inside_relocated_region() {
        let mut state = AppState::new();
        state
            .load_binary(Addr(0x0800), vec![0xEA; 16])
            .expect("load fixture");
        state.block_types = vec![BlockType::DataByte; 16];
        state
            .create_add_region_command(AddressRegion {
                id: RegionId(1),
                file_start: 8,
                file_end: 16,
                kind: RegionKind::Relocated {
                    runtime_origin: Addr(0x0334),
                },
                name: None,
                pre_label: None,
                disallow_inward: false,
                disallow_outward: false,
            })
            .expect("add region")
            .apply(&mut state);
        state.collapsed_blocks.push((8, 15));
        state.disassemble();

        let idx = state
            .line_index_containing_address(Addr(0x0336))
            .expect("address $0336 inside collapsed relocated block must resolve");
        assert!(state.disassembly[idx].is_collapsed);
        assert_eq!(state.disassembly[idx].file_offset, Some(8));
    }

    #[test]
    fn test_relative_branch_jump_targets_honor_symbolic_offset() {
        use super::super::types::{OffsetRadix, SymbolicOffset, SymbolicOffsetBase};

        let mut state = AppState::new();
        // $0800: BNE $0804 (D0 02), NOP (EA), NOP (EA), RTS (60)
        state
            .load_binary(Addr(0x0800), vec![0xD0, 0x02, 0xEA, 0xEA, 0x60])
            .expect("load fixture");
        state.block_types = vec![BlockType::Code; 5];
        state.annotations.update(Location::Offset(0), |e| {
            e.operand_offset = Some(SymbolicOffset {
                base: SymbolicOffsetBase::Location(Location::Offset(2)),
                offset: 2,
                radix: OffsetRadix::Decimal,
            });
        });
        state.disassemble();

        let branch_line = state
            .disassembly
            .iter()
            .find(|l| l.file_offset == Some(0))
            .expect("BNE line");
        let targets = state.resolve_disassembly_jump_targets(branch_line);
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].target_address, Addr(0x0802));
        assert_eq!(targets[0].target_location, Some(Location::Offset(2)));
    }

    #[test]
    fn test_line_index_for_address_zero_skips_enum_and_blank_preamble() {
        use super::super::types::EnumDefinition;
        use std::collections::BTreeMap;

        let mut state = AppState::new();
        state
            .load_binary(Addr(0x0800), vec![0xEA, 0x60])
            .expect("load fixture");
        state.block_types = vec![BlockType::Code; 2];
        let mut variants = BTreeMap::new();
        variants.insert(0, "NONE".to_string());
        let def = EnumDefinition {
            name: "ZeroVal".to_string(),
            description: None,
            variants,
            source_file: None,
        };
        state.enums.insert("ZeroVal".to_string(), def);
        state.disassemble();

        let idx = state
            .line_index_for_address(Addr::ZERO)
            .expect("nearest body line");
        let line = &state.disassembly[idx];
        assert!(
            !matches!(
                line.kind,
                DisassemblyLineKind::EnumDefinition | DisassemblyLineKind::Blank
            ),
            "line_index_for_address(Addr::ZERO) must skip EnumDefinition/Blank rows"
        );
        assert_eq!(line.address, Addr(0x0800));
    }

    #[test]
    fn test_collapsed_block_lookup_and_arrows_clamp_at_region_boundary() {
        let mut state = AppState::new();
        // Base [0..4): NOP, JMP $0335; R1 [4..8) @ $0334: NOP, NOP, NOP, RTS
        state
            .load_binary(
                Addr(0x0800),
                vec![0xEA, 0x4C, 0x35, 0x03, 0xEA, 0xEA, 0xEA, 0x60],
            )
            .expect("load fixture");
        state.block_types = vec![BlockType::Code; 8];
        state
            .create_add_region_command(AddressRegion {
                id: RegionId(1),
                file_start: 4,
                file_end: 8,
                kind: RegionKind::Relocated {
                    runtime_origin: Addr(0x0334),
                },
                name: None,
                pre_label: None,
                disallow_inward: false,
                disallow_outward: false,
            })
            .expect("add R1")
            .apply(&mut state);
        // Oversized stale collapsed entry [0..=7] crosses R1 boundary at 4.
        state.collapsed_blocks.push((0, 7));
        state.disassemble();

        let r1_idx = state
            .line_index_containing_offset(5)
            .expect("R1 byte offset 5");
        assert_eq!(state.disassembly[r1_idx].region_id, Some(RegionId(1)));
        assert!(
            !state.disassembly[r1_idx].is_collapsed,
            "oversized base collapsed range must clamp at R1 boundary"
        );
        assert!(
            state.cached_arrows.iter().all(|a| {
                state
                    .disassembly
                    .get(a.end)
                    .is_none_or(|l| l.region_id == Some(RegionId(1)) || l.file_offset != Some(0))
            }),
            "arrows targeting R1 offset 5 must not map to clamped Base collapsed block 0"
        );
    }
}
