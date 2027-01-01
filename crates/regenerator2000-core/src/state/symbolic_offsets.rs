//! Symbolic offset parsing, formatting, suggestion, effective-target extraction, and unified
//! Tier 1 (`operand_offset`) / Tier 2 (`address_offset`) planning on [`AppState`].
//!
//! Both the TUI action handler (`action_handlers::disassembly_handler`) and the MCP server
//! (`mcp::tools::modification_tools`) share the planning, validation, and atomic batch mutation
//! methods defined here.

use super::address_map::{
    AddressRegion, ExternalSpace, Location, RegionId, ResolutionTarget, TargetSpace,
};
use super::app_state::AppState;
use super::project::Label;
use super::types::{
    Addr, AddrSpan, BlockType, EffectiveTarget, ImmediateFormat, LabelKind, LabelLocality,
    LabelType, OffsetAddressing, OffsetParentheses, OffsetRadix, OffsetSpan, OperandTargetSite,
    SymbolicOffset, SymbolicOffsetBase, SymbolicOffsetSuggestion, SymbolicOffsetUpdate,
};
use crate::commands::Command;
use crate::cpu::AddressingMode;
use crate::disassembler::symbols::{self, ScopeNameMap};
use crate::disassembler::{self, Disassembler};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Display};

/// Exact offsets and addresses for a 2-byte pair inside a `LoHiAddress` / `HiLoAddress` table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SplitTablePair {
    /// Byte offset of the first half (`lo` for `LoHiAddress`, `hi` for `HiLoAddress`).
    pub first_off: usize,
    /// Byte offset of the second half (`hi` for `LoHiAddress`, `lo` for `HiLoAddress`).
    pub second_off: usize,
    /// Runtime address of the first half.
    pub first_addr: Addr,
    /// Runtime address of the second half.
    pub second_addr: Addr,
    /// Combined 16-bit target address formed by the pair's bytes.
    pub raw_target: Addr,
}

/// Checked outcome of [`AppState::plan_user_label_or_address_offset_at`].
enum LabelOrAddressOffsetPlan {
    AddressOffset(Option<SymbolicOffset>),
    PlainLabel,
}

#[derive(Debug)]
struct CachedBaseLookup {
    token: String,
    site_loc: Option<Location>,
    scope: Option<OffsetSpan>,
    result: Result<(SymbolicOffsetBase, Addr), String>,
}

/// Memoizes `(base_token, current_scope) -> Addr` across multi-address range evaluations
/// so scanning a `K`-entry table or struct range against `L` project labels runs in
/// `O(L + K log S)` rather than `O(K * L)`.
#[derive(Debug, Default)]
pub(crate) struct SymbolicBaseCache {
    last: Option<CachedBaseLookup>,
}

/// Submission payload checked by [`validate_symbolic_offset_submission`] and applied by
/// [`AppAction::ApplySymbolicOffset`](crate::state::actions::AppAction::ApplySymbolicOffset).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SymbolicOffsetSubmission<'app> {
    /// Referencing instruction or table entry [`Addr`], when editing an operand site.
    pub site_address: Option<Addr>,
    /// Canonical referencing site [`Location`], when editing an operand site.
    pub site_location: Option<Location>,
    /// Primary effective target [`Addr`].
    pub target_address: Addr,
    /// Canonical effective target [`Location`], when unambiguous.
    pub target_location: Option<Location>,
    /// Optional inclusive `(start, end)` [`Addr`] range when applying across a visual selection.
    pub address_range: Option<(Addr, Addr)>,
    /// Optional inclusive [`OffsetSpan`] byte range when applying across an in-binary selection.
    pub offset_range: Option<OffsetSpan>,
    /// Raw user-entered expression (empty or `"0"` clears the offset).
    pub input: &'app str,
    /// `true` to apply Tier 2 (`address_offset`) globally, or `false` to apply Tier 1 (`operand_offset`).
    pub is_global: bool,
    /// `true` when checking a 2-byte zero-page instruction operand (`base <= $00FF`).
    pub is_zero_page_mode: bool,
}

/// Target annotation tier selected for symbolic offset planning.
#[cfg(feature = "mcp")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SymbolicTargetTier {
    /// Tier 1 (`AddressEntry::operand_offset`) on referencing instruction/table sites.
    Operand,
    /// Tier 2 (`AddressEntry::address_offset`) globally on target memory locations.
    Address,
}

/// Policy applied when a non-clear symbolic expression evaluates to zero displacement (`offset == 0`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ZeroDisplacementPolicy {
    /// Treat zero displacement as clearing the symbolic offset (interactive TUI behavior).
    Clear,
    /// Skip zero-displacement entries in multi-target ranges and reject single/all-zero batches
    /// (MCP behavior).
    SkipOrReject,
}

/// Normalized evaluation parameters shared between TUI and MCP symbolic offset planners.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SymbolicOffsetEvalSpec<'expr> {
    /// Normalized symbolic expression input string.
    pub input: &'expr str,
    /// Optional explicit radix override (e.g. from MCP `"radix"` parameter).
    pub override_radix: Option<OffsetRadix>,
    /// Whether the caller explicitly requested clearing (`""`, `"0"`, MCP `offset: 0`, etc.).
    pub is_clear: bool,
    /// Behavior when a non-clear expression matches the target with `offset == 0`.
    pub zero_displacement: ZeroDisplacementPolicy,
}

impl<'expr> SymbolicOffsetEvalSpec<'expr> {
    /// Constructs an evaluation spec for interactive TUI submissions.
    #[must_use]
    pub(crate) fn from_tui_input(input: &'expr str) -> Self {
        Self {
            input,
            override_radix: None,
            is_clear: AppState::is_symbolic_clear_input(input),
            zero_displacement: ZeroDisplacementPolicy::Clear,
        }
    }

    /// Evaluates this specification against `effective_addr` on `state`.
    fn evaluate_at_cached(
        &self,
        state: &AppState,
        site_loc: Option<Location>,
        effective_addr: Addr,
        addressing: OffsetAddressing,
        current_scope: Option<OffsetSpan>,
        cache: &mut SymbolicBaseCache,
    ) -> Result<Option<SymbolicOffset>, SymbolicOffsetPlanError> {
        if self.is_clear && self.input.is_empty() {
            return Ok(None);
        }
        let mut parsed = state
            .parse_symbolic_offset_input_at_cached(
                site_loc,
                self.input,
                effective_addr,
                addressing,
                current_scope,
                cache,
            )
            .map_err(SymbolicOffsetPlanError::Message)?;
        if let (Some(sym), Some(r)) = (&mut parsed, self.override_radix) {
            sym.radix = r;
        }
        Ok(parsed)
    }
}

/// Typed planning error returned by shared core symbolic-offset planning methods.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SymbolicOffsetPlanError {
    /// Target address matched multiple non-isolated overlay spaces without a region pin.
    AmbiguousTarget {
        /// Target address that was ambiguous.
        addr: Addr,
        /// Candidate spaces matching `addr`.
        spaces: Vec<TargetSpace>,
    },
    /// Validation, syntax, bounds, zero-page, or pre-label error message.
    Message(String),
}

impl Display for SymbolicOffsetPlanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AmbiguousTarget { addr, .. } => {
                write!(
                    f,
                    "Target address ${:04X} is ambiguous across multiple regions",
                    addr.0
                )
            }
            Self::Message(msg) => f.write_str(msg),
        }
    }
}

/// Checked symbolic offset mutation plan ready for execution on [`AppState`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SymbolicOffsetPlan {
    /// Tier 1 (`operand_offset`) updates across one or more instruction/table sites.
    Operand {
        updates: Vec<SymbolicOffsetUpdate>,
        site_count: usize,
        is_clear: bool,
    },
    /// Tier 2 (`address_offset`) updates across target locations, with referencing sites for
    /// clearing any shadowing Tier 1 `operand_offset`s.
    Address {
        updates: Vec<SymbolicOffsetUpdate>,
        site_locations: Vec<Location>,
        is_clear: bool,
    },
}

impl SymbolicOffsetPlan {
    /// Applies the planned Tier 1 or Tier 2 symbolic offset updates atomically to `state`.
    pub(crate) fn apply(&self, state: &mut AppState) {
        match self {
            Self::Operand { updates, .. } => {
                state.apply_operand_offsets_at(updates);
            }
            Self::Address {
                updates,
                site_locations,
                ..
            } => {
                state.apply_address_offsets_for_sites_at(updates, site_locations);
            }
        }
    }
}

/// Checks a symbolic offset submission without mutating [`AppState`].
///
/// Frontends call this before emitting [`AppAction::ApplySymbolicOffset`](crate::state::actions::AppAction::ApplySymbolicOffset).
/// Invalid expressions show an inline error and keep the dialog open with user text intact.
///
/// # Errors
///
/// Returns an error message when `req` fails expression parsing, 16-bit non-wrapping bounds,
/// or 2-byte zero-page base rules.
///
/// # Examples
///
/// ```
/// use regenerator2000_core::action_handlers::disassembly_handler::{
///     SymbolicOffsetSubmission, validate_symbolic_offset_submission,
/// };
/// use regenerator2000_core::state::{Addr, AppState, Label, LabelKind, LabelType, Location};
///
/// let mut state = AppState::new();
/// state.labels.insert(
///     Location::external_base(Addr(0x00FB)),
///     vec![Label {
///         name: "zp_ptr".to_string(),
///         kind: LabelKind::User,
///         label_type: LabelType::ZeroPagePointer,
///     }],
/// );
///
/// let valid = SymbolicOffsetSubmission {
///     site_address: Some(Addr(0x1000)),
///     site_location: None,
///     target_address: Addr(0x00FC),
///     target_location: None,
///     address_range: None,
///     offset_range: None,
///     input: "zp_ptr + 1",
///     is_global: true,
///     is_zero_page_mode: true,
/// };
/// assert!(validate_symbolic_offset_submission(&state, &valid).is_ok());
///
/// let mismatch = SymbolicOffsetSubmission {
///     input: "zp_ptr + 2",
///     ..valid
/// };
/// assert!(validate_symbolic_offset_submission(&state, &mismatch).is_err());
/// ```
pub fn validate_symbolic_offset_submission(
    state: &AppState,
    req: &SymbolicOffsetSubmission<'_>,
) -> Result<(), String> {
    state
        .plan_symbolic_offset_submission(req)
        .map(|_| ())
        .map_err(|err| err.to_string())
}

impl AppState {
    /// Returns `true` when byte `offset` starts a new sub-block inside a split byte table.
    ///
    /// Matches the sub-block split rules in `disassembler::handlers` and `analyzer::contiguous_block_len`.
    #[must_use]
    pub(crate) fn is_split_table_subblock_boundary_at_offset(&self, offset: usize) -> bool {
        if self.is_virtual_splitter_at_offset(offset) {
            return true;
        }
        self.annotations
            .get(Location::Offset(offset))
            .is_some_and(|e| e.user_line_comment.is_some() || e.user_side_comment.is_some())
    }

    /// Computes `(run_start_pc, byte_count)` for the contiguous `target_type` split-table
    /// sub-block containing byte offset `pc`, stopping at [`AddressRegion`] boundaries.
    #[must_use]
    pub(crate) fn split_table_subblock_bounds(
        &self,
        pc: usize,
        target_type: BlockType,
    ) -> (usize, usize) {
        let data_len = self.raw_data.len();
        let space_bounds = self.address_map.span_bounds_at(pc, data_len);
        let mut run_start = pc;
        while run_start > space_bounds.start {
            if self.is_split_table_subblock_boundary_at_offset(run_start) {
                break;
            }
            if self.block_types.get(run_start - 1) != Some(&target_type) {
                break;
            }
            run_start -= 1;
        }

        let mut count = 0;
        while run_start + count < space_bounds.end
            && self.block_types.get(run_start + count) == Some(&target_type)
        {
            if count > 0 && self.is_split_table_subblock_boundary_at_offset(run_start + count) {
                break;
            }
            count += 1;
        }

        (run_start, count)
    }

    /// Resolves exact byte offsets and runtime addresses for a 2-byte pair inside a
    /// [`BlockType::LoHiAddress`] or [`BlockType::HiLoAddress`] split address table.
    #[must_use]
    pub(crate) fn split_table_pair_in_bounds(
        &self,
        pc: usize,
        target_type: BlockType,
        run_start: usize,
        count: usize,
    ) -> Option<SplitTablePair> {
        if !matches!(target_type, BlockType::LoHiAddress | BlockType::HiLoAddress) {
            return None;
        }

        let pair_count = count / 2;
        let offset_in_run = pc.checked_sub(run_start)?;
        if pair_count == 0 || offset_in_run >= pair_count * 2 {
            return None;
        }

        let pair_idx = offset_in_run % pair_count;
        let first_off = run_start + pair_idx;
        let second_off = run_start + pair_count + pair_idx;
        let first_byte = *self.raw_data.get(first_off)?;
        let second_byte = *self.raw_data.get(second_off)?;
        let (lo, hi) = if target_type == BlockType::LoHiAddress {
            (first_byte, second_byte)
        } else {
            (second_byte, first_byte)
        };

        let first_addr = self.address_map.offset_to_addr(first_off)?;
        let second_addr = self.address_map.offset_to_addr(second_off)?;
        let raw_target = Addr(u16::from_le_bytes([lo, hi]));
        Some(SplitTablePair {
            first_off,
            second_off,
            first_addr,
            second_addr,
            raw_target,
        })
    }

    /// Resolves [`SplitTablePair`] when byte offset `pc` lies inside a valid
    /// 2-byte pair of a [`BlockType::LoHiAddress`] or [`BlockType::HiLoAddress`] split address table.
    #[must_use]
    pub(crate) fn split_table_pair_at_offset(&self, pc: usize) -> Option<SplitTablePair> {
        self.address_map.offset_to_addr(pc)?;
        let target_type = *self.block_types.get(pc)?;
        if !matches!(target_type, BlockType::LoHiAddress | BlockType::HiLoAddress) {
            return None;
        }

        let (run_start, count) = self.split_table_subblock_bounds(pc, target_type);
        self.split_table_pair_in_bounds(pc, target_type, run_start, count)
    }

    /// Resolves [`SplitTablePair`] when `addr` lies unambiguously inside a
    /// valid 2-byte pair of a [`BlockType::LoHiAddress`] or [`BlockType::HiLoAddress`] split address
    /// table.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn split_table_pair_at_address(&self, addr: Addr) -> Option<SplitTablePair> {
        let candidates = self
            .address_map
            .candidates_for_addr(addr, self.raw_data.len());
        match candidates.as_slice() {
            &[candidate] => self.split_table_pair_at_offset(candidate.offset),
            _ => None,
        }
    }

    /// Extracts [`OperandTargetSite`] records across inclusive byte offsets `start_pc..=end_pc`,
    /// enforcing hard [`AddressRegion`] boundaries and skipping `NonAddressable` spans.
    #[must_use]
    pub fn effective_targets_with_pair_in_offset_range(
        &self,
        start_pc: usize,
        end_pc: usize,
    ) -> Vec<OperandTargetSite> {
        let data_len = self.raw_data.len();
        if data_len == 0 || start_pc > end_pc || start_pc >= data_len {
            return Vec::new();
        }
        let end_pc = end_pc.min(data_len - 1);

        let mut seen = BTreeSet::new();
        let mut ordered = BTreeMap::new();
        let mut pc = start_pc;

        while pc <= end_pc {
            let space_bounds = self.address_map.span_bounds_at(pc, data_len);
            if self.address_map.offset_to_addr(pc).is_none() {
                pc = space_bounds.end;
                continue;
            }
            let space_end_inclusive = end_pc.min(space_bounds.end.saturating_sub(1));

            let current_type = self.block_types.get(pc).copied().unwrap_or(BlockType::Code);
            match current_type {
                BlockType::Code => {
                    let mut cur_pc = pc;
                    while cur_pc > space_bounds.start
                        && self.block_types.get(cur_pc - 1) == Some(&BlockType::Code)
                    {
                        cur_pc -= 1;
                    }

                    while cur_pc <= space_end_inclusive
                        && self.block_types.get(cur_pc) == Some(&BlockType::Code)
                    {
                        let opcode_byte = self.raw_data[cur_pc];
                        let valid_opcode = self
                            .disassembler
                            .opcodes
                            .get(usize::from(opcode_byte))
                            .and_then(|op| op.as_ref())
                            .filter(|op| !op.illegal || self.settings.use_illegal_opcodes);

                        let Some(opcode) = valid_opcode else {
                            cur_pc += 1;
                            continue;
                        };

                        if opcode.mnemonic == "BRK"
                            && !self.settings.brk_single_byte
                            && cur_pc + 1 < space_bounds.end
                            && self.block_types.get(cur_pc + 1) == Some(&BlockType::Code)
                        {
                            cur_pc += 2;
                            continue;
                        }

                        let size = usize::from(opcode.size);
                        let all_code = cur_pc + size <= space_bounds.end
                            && (1..size).all(|i| {
                                self.block_types.get(cur_pc + i) == Some(&BlockType::Code)
                            });
                        if !all_code {
                            cur_pc += 1;
                            continue;
                        }

                        if cur_pc >= start_pc
                            && let Some(site_addr) = self.address_map.offset_to_addr(cur_pc)
                        {
                            let site_location = Location::Offset(cur_pc);
                            let extracted = match opcode.mode {
                                AddressingMode::Immediate => self
                                    .annotations
                                    .get(site_location)
                                    .and_then(|e| e.immediate_format)
                                    .and_then(|fmt| match fmt {
                                        ImmediateFormat::LowByte(target)
                                        | ImmediateFormat::HighByte(target) => {
                                            Some((target, false))
                                        }
                                        _ => None,
                                    }),
                                AddressingMode::ZeroPage
                                | AddressingMode::ZeroPageX
                                | AddressingMode::ZeroPageY
                                | AddressingMode::IndirectX
                                | AddressingMode::IndirectY => {
                                    Some((Addr(u16::from(self.raw_data[cur_pc + 1])), true))
                                }
                                AddressingMode::Absolute
                                | AddressingMode::AbsoluteX
                                | AddressingMode::AbsoluteY
                                | AddressingMode::Indirect => Some((
                                    Addr(u16::from_le_bytes([
                                        self.raw_data[cur_pc + 1],
                                        self.raw_data[cur_pc + 2],
                                    ])),
                                    false,
                                )),
                                AddressingMode::Relative
                                | AddressingMode::Implied
                                | AddressingMode::Accumulator
                                | AddressingMode::Unknown => None,
                            };

                            if let Some((raw_target, is_zp)) = extracted
                                && seen.insert(site_location)
                            {
                                ordered.insert(
                                    cur_pc,
                                    OperandTargetSite {
                                        site_location,
                                        site_addr,
                                        raw_target,
                                        is_zero_page_mode: is_zp,
                                        second_pair_location: None,
                                        second_pair_addr: None,
                                    },
                                );
                            }
                        }

                        cur_pc += size;
                    }

                    pc = cur_pc.max(pc + 1);
                }
                BlockType::Address => {
                    let mut cur_pc = pc;
                    while cur_pc > space_bounds.start
                        && self.block_types.get(cur_pc - 1) == Some(&BlockType::Address)
                    {
                        cur_pc -= 1;
                    }

                    while cur_pc <= space_end_inclusive
                        && self.block_types.get(cur_pc) == Some(&BlockType::Address)
                    {
                        let has_pair = cur_pc + 1 < space_bounds.end
                            && self.block_types.get(cur_pc + 1) == Some(&BlockType::Address)
                            && !self.is_virtual_splitter_at_offset(cur_pc + 1);

                        if has_pair {
                            if cur_pc + 1 >= start_pc
                                && cur_pc <= end_pc
                                && let Some(word_addr) = self.address_map.offset_to_addr(cur_pc)
                            {
                                let raw_target = Addr(u16::from_le_bytes([
                                    self.raw_data[cur_pc],
                                    self.raw_data[cur_pc + 1],
                                ]));
                                let site_location = Location::Offset(cur_pc);
                                if seen.insert(site_location) {
                                    ordered.insert(
                                        cur_pc,
                                        OperandTargetSite {
                                            site_location,
                                            site_addr: word_addr,
                                            raw_target,
                                            is_zero_page_mode: false,
                                            second_pair_location: None,
                                            second_pair_addr: None,
                                        },
                                    );
                                }
                            }
                            cur_pc += 2;
                        } else {
                            cur_pc += 1;
                        }
                    }

                    pc = cur_pc.max(pc + 1);
                }
                BlockType::LoHiAddress | BlockType::HiLoAddress => {
                    let (run_start, count) = self.split_table_subblock_bounds(pc, current_type);
                    let pair_count = count / 2;
                    let sub_end_exclusive = (run_start + count).min(space_end_inclusive + 1);

                    if pair_count > 0 {
                        for b_pc in pc..sub_end_exclusive {
                            let offset_in_run = b_pc - run_start;
                            if offset_in_run >= pair_count * 2 {
                                break;
                            }
                            let pair_idx = offset_in_run % pair_count;
                            let first_byte = self.raw_data[run_start + pair_idx];
                            let second_byte = self.raw_data[run_start + pair_count + pair_idx];
                            let (lo, hi) = if current_type == BlockType::LoHiAddress {
                                (first_byte, second_byte)
                            } else {
                                (second_byte, first_byte)
                            };
                            let first_off = run_start + pair_idx;
                            let second_off = run_start + pair_count + pair_idx;
                            let site_location = Location::Offset(first_off);
                            if seen.insert(site_location)
                                && let (Some(site_addr), Some(second_addr)) = (
                                    self.address_map.offset_to_addr(first_off),
                                    self.address_map.offset_to_addr(second_off),
                                )
                            {
                                let raw_target = Addr(u16::from_le_bytes([lo, hi]));
                                ordered.insert(
                                    first_off,
                                    OperandTargetSite {
                                        site_location,
                                        site_addr,
                                        raw_target,
                                        is_zero_page_mode: false,
                                        second_pair_location: Some(Location::Offset(second_off)),
                                        second_pair_addr: Some(second_addr),
                                    },
                                );
                            }
                        }
                    }

                    pc = (run_start + count).max(pc + 1);
                }
                _ => {
                    pc += 1;
                }
            }
        }

        ordered.into_values().collect()
    }

    /// Extracts [`OperandTargetSite`] records across `start_addr..=end_addr`.
    ///
    /// Scans in `O(N)` time and deduplicates results by canonical `site_location` in ascending order.
    /// For [`BlockType::LoHiAddress`] and [`BlockType::HiLoAddress`] pairs, `site_addr` is the first-half
    /// byte address and `second_pair_addr` is `Some(second_half_addr)`. For [`BlockType::Code`] and
    /// [`BlockType::Address`] entries, `second_pair_addr` is `None`.
    #[must_use]
    pub fn effective_targets_with_pair_in_range(
        &self,
        start_addr: Addr,
        end_addr: Addr,
    ) -> Vec<OperandTargetSite> {
        if self.raw_data.is_empty() || start_addr > end_addr {
            return Vec::new();
        }

        let origin = self.origin();
        let data_len = self.raw_data.len();
        let bin_start = usize::from(origin.0);
        let bin_end = bin_start
            .saturating_add(data_len.saturating_sub(1))
            .min(0xFFFF);
        let clamped_start = usize::from(start_addr.0).max(bin_start);
        let clamped_end = usize::from(end_addr.0).min(bin_end);
        if clamped_start > clamped_end {
            return Vec::new();
        }

        let start_pc = clamped_start - bin_start;
        let end_pc = (clamped_end - bin_start).min(data_len.saturating_sub(1));
        self.effective_targets_with_pair_in_offset_range(start_pc, end_pc)
    }

    /// Extracts [`EffectiveTarget`] records across `start_addr..=end_addr`.
    ///
    /// # Examples
    ///
    /// ```
    /// use regenerator2000_core::state::{
    ///     Addr, AppState, BlockType, EffectiveTarget, OffsetAddressing,
    /// };
    ///
    /// let mut state = AppState::new();
    /// state.set_origin(Addr(0x1000));
    /// // $1000: STA $FC (ZeroPage), $1002: LDA $1FFF,X (AbsoluteX), $1005: BNE $1000 (Relative)
    /// state.raw_data = vec![0x85, 0xFC, 0xBD, 0xFF, 0x1F, 0xD0, 0xF9];
    /// state.block_types = vec![BlockType::Code; state.raw_data.len()];
    ///
    /// let targets = state.effective_targets_in_range(Addr(0x1000), Addr(0x1006));
    /// assert_eq!(
    ///     targets,
    ///     vec![
    ///         EffectiveTarget {
    ///             site_addr: Addr(0x1000),
    ///             raw_target: Addr(0x00FC),
    ///             addressing: OffsetAddressing::ZeroPage,
    ///         },
    ///         EffectiveTarget {
    ///             site_addr: Addr(0x1002),
    ///             raw_target: Addr(0x1FFF),
    ///             addressing: OffsetAddressing::Absolute,
    ///         },
    ///     ]
    /// );
    /// ```
    #[must_use]
    pub fn effective_targets_in_range(
        &self,
        start_addr: Addr,
        end_addr: Addr,
    ) -> Vec<EffectiveTarget> {
        self.effective_targets_with_pair_in_range(start_addr, end_addr)
            .into_iter()
            .map(|t| EffectiveTarget {
                site_addr: t.site_addr,
                raw_target: t.raw_target,
                addressing: OffsetAddressing::from_zero_page(t.is_zero_page_mode),
            })
            .collect()
    }

    /// Extracts the [`EffectiveTarget`] at the single address `addr`, if any.
    #[must_use]
    pub fn effective_target_at_address(&self, addr: Addr) -> Option<EffectiveTarget> {
        self.effective_targets_in_range(addr, addr)
            .into_iter()
            .next()
    }

    /// Returns active labels at `addr`, falling back to non-excluded [`AppState::system_labels`]
    /// when [`AppState::labels`] has no entry for `addr`.
    #[must_use]
    pub(crate) fn effective_labels_at(&self, addr: Addr) -> &[Label] {
        self.effective_labels_at_location(self.base_location_for_addr(addr))
    }

    /// Returns the inclusive [`OffsetSpan`] of the lexical scope enclosing `offset`.
    #[must_use]
    pub fn enclosing_scope_for_offset(&self, offset: usize) -> Option<OffsetSpan> {
        self.annotations
            .scopes()
            .range(..=offset)
            .next_back()
            .filter(|&(_, &e)| offset <= e)
            .map(|(&start, &end)| OffsetSpan { start, end })
    }

    /// Returns the inclusive [`AddrSpan`] of the lexical scope enclosing `addr` in `O(log S)` time.
    #[must_use]
    pub fn enclosing_scope_for_address(&self, addr: Addr) -> Option<AddrSpan> {
        let off = addr.offset_from(self.origin());
        if off >= self.raw_data.len() {
            return None;
        }
        self.enclosing_scope_for_offset(off).map(|span| AddrSpan {
            start: self.address_map.physical_addr(span.start),
            end: self.address_map.physical_addr(span.end),
        })
    }

    /// Resolves `base_str` to `(SymbolicOffsetBase, Addr)`, using `cache` to skip repeated scans.
    fn resolve_symbolic_base_cached(
        &self,
        base_str: &str,
        site_loc: Option<Location>,
        current_scope: Option<OffsetSpan>,
        cache: Option<&mut SymbolicBaseCache>,
    ) -> Result<(SymbolicOffsetBase, Addr), String> {
        let trimmed = base_str.trim();
        if let Some(c) = cache.as_deref()
            && let Some(entry) = &c.last
            && entry.token == trimmed
            && entry.site_loc == site_loc
            && entry.scope == current_scope
        {
            return entry.result.clone();
        }

        let res = self.resolve_symbolic_base(trimmed, site_loc, current_scope);
        if let Some(c) = cache {
            c.last = Some(CachedBaseLookup {
                token: trimmed.to_string(),
                site_loc,
                scope: current_scope,
                result: res.clone(),
            });
        }
        res
    }

    /// Searches `scopes` for `name`.
    fn find_label_in_scope(&self, name: &str, scopes: &[OffsetSpan]) -> Option<(Location, Addr)> {
        let stripped = name.strip_prefix(['_', '.', '@']);
        let matches_local = |l: &Label| {
            l.label_type == LabelType::LocalUserDefined
                && (l.name == name || stripped.is_some_and(|st| l.name == st))
        };
        for &span in scopes {
            for (&loc, label_vec) in self
                .labels
                .range(Location::Offset(span.start)..=Location::Offset(span.end))
            {
                let Some(addr) = self.location_to_addr(loc) else {
                    continue;
                };
                if label_vec.iter().any(|l| {
                    (l.name == name || matches_local(l))
                        && (l.kind == LabelKind::User
                            || !symbols::has_active_address_offset(
                                loc,
                                &self.labels,
                                &self.annotations,
                                &self.address_map,
                            ))
                }) {
                    return Some((loc, addr));
                }
            }
        }
        None
    }

    /// Returns the explicit [`AddressRegion`] containing or isolating `loc`, if any.
    #[must_use]
    fn region_for_location(&self, loc: Location) -> Option<&AddressRegion> {
        match loc {
            Location::Offset(off) => self.address_map.region_at_offset(off),
            Location::External {
                space: ExternalSpace::Isolated(rid),
                ..
            } => self.address_map.region_by_id(rid),
            Location::External {
                space: ExternalSpace::Base,
                ..
            } => None,
            Location::PreLabel(rid) => self.address_map.region_by_id(rid),
        }
    }

    /// Resolves a numeric `addr` to a [`SymbolicOffsetBase`] from optional `site_loc`, rejecting
    /// addresses claimed by multiple non-isolated spaces when not resolved by same-region priority.
    fn resolve_addr_to_symbolic_base_at(
        &self,
        site_loc: Option<Location>,
        addr: Addr,
    ) -> Result<SymbolicOffsetBase, String> {
        if let Some(site) = site_loc {
            match site {
                Location::Offset(site_off) => {
                    let pinned = self.annotations.get(site).and_then(|e| e.target_region);
                    return match self.address_map.resolve_target(
                        Some(site_off),
                        addr,
                        pinned,
                        self.raw_data.len(),
                    ) {
                        ResolutionTarget::Location(loc) => {
                            Ok(SymbolicOffsetBase::from_location(loc))
                        }
                        ResolutionTarget::Ambiguous(_) => Err(format!(
                            "Ambiguous base address '${:04X}' matches multiple regions",
                            addr.0
                        )),
                    };
                }
                Location::External {
                    space: ExternalSpace::Isolated(rid),
                    ..
                } => {
                    let loc = self
                        .address_map
                        .region_by_id(rid)
                        .and_then(|r| r.addr_to_offset(addr))
                        .map_or_else(|| Location::external_isolated(addr, rid), Location::Offset);
                    return Ok(SymbolicOffsetBase::Location(loc));
                }
                Location::External {
                    space: ExternalSpace::Base,
                    ..
                }
                | Location::PreLabel(_) => {}
            }
        }
        let candidates = self
            .address_map
            .candidates_for_addr(addr, self.raw_data.len());
        match candidates.as_slice() {
            [] => Ok(SymbolicOffsetBase::Location(Location::external_base(addr))),
            &[candidate] => Ok(SymbolicOffsetBase::Location(Location::Offset(
                candidate.offset,
            ))),
            _ => Err(format!(
                "Ambiguous base address '${:04X}' matches multiple regions",
                addr.0
            )),
        }
    }

    /// Resolves a base symbol identifier or numeric address literal to `(SymbolicOffsetBase, Addr)`.
    fn resolve_symbolic_base(
        &self,
        base_str: &str,
        site_loc: Option<Location>,
        current_scope: Option<OffsetSpan>,
    ) -> Result<(SymbolicOffsetBase, Addr), String> {
        let trimmed = base_str.trim();
        if trimmed.is_empty() {
            return Err("Missing base symbol or address".to_string());
        }

        // 1. Hexadecimal (`$XXXX`, `0xXXXX`) or decimal numeric address literals.
        if let Some(hex) = trimmed.strip_prefix('$') {
            let v = u16::from_str_radix(hex, 16)
                .map_err(|_| format!("Invalid hexadecimal base address '{trimmed}'"))?;
            let addr = Addr(v);
            let base = self.resolve_addr_to_symbolic_base_at(site_loc, addr)?;
            return Ok((base, addr));
        }
        if let Some(hex) = trimmed
            .strip_prefix("0x")
            .or_else(|| trimmed.strip_prefix("0X"))
        {
            let v = u16::from_str_radix(hex, 16)
                .map_err(|_| format!("Invalid hexadecimal base address '{trimmed}'"))?;
            let addr = Addr(v);
            let base = self.resolve_addr_to_symbolic_base_at(site_loc, addr)?;
            return Ok((base, addr));
        }
        if trimmed.bytes().next().is_some_and(|b| b.is_ascii_digit()) {
            let v: u16 = trimmed
                .parse()
                .map_err(|_| format!("Invalid decimal base address '{trimmed}'"))?;
            let addr = Addr(v);
            let base = self.resolve_addr_to_symbolic_base_at(site_loc, addr)?;
            return Ok((base, addr));
        }

        // 2. Explicit scope-qualified reference (`scope.member` or `scope::member`).
        let first_len = trimmed.chars().next().map_or(0, char::len_utf8);
        let scoped_split = trimmed.split_once("::").or_else(|| {
            trimmed[first_len..].find('.').map(|dot_rel| {
                (
                    &trimmed[..first_len + dot_rel],
                    &trimmed[first_len + dot_rel + 1..],
                )
            })
        });
        if let Some((scope_name, member_name)) = scoped_split {
            if scope_name.is_empty() || member_name.is_empty() {
                return Err(format!("Invalid scoped symbol '{trimmed}'"));
            }
            let matching_scopes: Vec<OffsetSpan> = self
                .annotations
                .scopes()
                .iter()
                .filter(|&(&s_off, _)| {
                    let s_loc = Location::Offset(s_off);
                    self.labels
                        .get(&s_loc)
                        .is_some_and(|v| v.iter().any(|l| l.name == scope_name))
                        && !symbols::has_active_address_offset(
                            s_loc,
                            &self.labels,
                            &self.annotations,
                            &self.address_map,
                        )
                })
                .map(|(&start, &end)| OffsetSpan { start, end })
                .collect();

            if matching_scopes.is_empty() {
                return Err(format!(
                    "Unknown scope '{scope_name}' in expression '{trimmed}'"
                ));
            }

            return self
                .find_label_in_scope(member_name, &matching_scopes)
                .map(|(loc, addr)| (SymbolicOffsetBase::Location(loc), addr))
                .ok_or_else(|| format!("Unknown scoped symbol '{trimmed}'"));
        }

        // 3. Scoped zero-page variable alias or local symbol inside `current_scope`.
        if let Some(span) = current_scope {
            if let Some(vars) = self.annotations.scope_vars(span.start)
                && let Some((&zp_addr, _)) = vars
                    .iter()
                    .find(|(_, name)| name.eq_ignore_ascii_case(trimmed))
            {
                let base = self.resolve_addr_to_symbolic_base_at(site_loc, zp_addr)?;
                return Ok((base, zp_addr));
            }
            if let Some((loc, addr)) = self.find_label_in_scope(trimmed, &[span]) {
                return Ok((SymbolicOffsetBase::Location(loc), addr));
            }
        }

        // 4. Region `PreLabel` storage symbols.
        for region in self.address_map.regions() {
            if self.effective_pre_label(region.id) == Some(trimmed) {
                return Ok((
                    SymbolicOffsetBase::PreLabel(region.id),
                    self.address_map.physical_addr(region.file_start),
                ));
            }
        }

        // 5. Global symbol lookup ordered by precedence (`User` > `System` > `Auto`),
        // preferring labels within the same region as `site_loc` if auto labels collide.
        let site_region = site_loc
            .and_then(|loc| self.region_for_location(loc))
            .map(|r| r.id);
        let stripped_local = trimmed.strip_prefix(['_', '.', '@']);
        let mut best_match: Option<(u8, bool, Location, Addr)> = None;
        for (&loc, label_vec) in &self.labels {
            let Some(addr) = self.location_to_addr(loc) else {
                continue;
            };
            let same_region = site_region.is_some_and(|rid| match loc {
                Location::Offset(off) => self
                    .address_map
                    .region_at_offset(off)
                    .is_some_and(|r| r.id == rid),
                Location::External {
                    space: ExternalSpace::Isolated(r),
                    ..
                } => r == rid,
                Location::External {
                    space: ExternalSpace::Base,
                    ..
                }
                | Location::PreLabel(_) => false,
            });
            for label in label_vec {
                let matches_name = label.name == trimmed
                    || stripped_local.is_some_and(|st| {
                        label.label_type == LabelType::LocalUserDefined && label.name == st
                    });
                if !matches_name {
                    continue;
                }
                let rank = match label.kind {
                    LabelKind::User => 0,
                    LabelKind::System => 1,
                    LabelKind::Auto => 2,
                };
                let is_better = match best_match {
                    None => true,
                    Some((best_rank, best_same_region, _, _)) => {
                        rank < best_rank || (rank == best_rank && same_region && !best_same_region)
                    }
                };
                if !is_better {
                    continue;
                }
                if label.kind != LabelKind::User
                    && symbols::has_active_address_offset(
                        loc,
                        &self.labels,
                        &self.annotations,
                        &self.address_map,
                    )
                {
                    continue;
                }
                if label.label_type == LabelType::LocalUserDefined
                    && let Location::Offset(off) = loc
                    && self.enclosing_scope_for_offset(off).is_some()
                {
                    continue;
                }
                best_match = Some((rank, same_region, loc, addr));
                if rank == 0 && same_region {
                    return Ok((SymbolicOffsetBase::from_location(loc), addr));
                }
            }
        }

        let reduced_best = best_match.map(|(rank, _, loc, addr)| (rank, loc, addr));
        let final_best = self.resolve_unreferenced_system_base(trimmed, reduced_best);

        final_best
            .map(|(_, loc, addr)| (SymbolicOffsetBase::from_location(loc), addr))
            .ok_or_else(|| format!("Unknown base symbol '{trimmed}'"))
    }

    /// Checks `self.system_labels` for `trimmed` when no higher-rank match exists in `self.labels`.
    fn resolve_unreferenced_system_base(
        &self,
        trimmed: &str,
        mut best_match: Option<(u8, Location, Addr)>,
    ) -> Option<(u8, Location, Addr)> {
        if best_match.is_some_and(|(best_rank, _, _)| best_rank <= 1) {
            return best_match;
        }
        for (&addr, label_vec) in &self.system_labels {
            if !label_vec.iter().any(|l| l.name == trimmed) {
                continue;
            }
            let loc = self.base_location_for_addr(addr);
            if self.excluded_addresses.contains(&addr)
                || self.user_excluded_addresses.contains(&loc)
                || symbols::has_active_address_offset(
                    loc,
                    &self.labels,
                    &self.annotations,
                    &self.address_map,
                )
            {
                continue;
            }
            best_match = Some((1, loc, addr));
            break;
        }
        best_match
    }

    /// Returns `true` when `input` is a symbolic-offset clear token (`""`, `"0"`, `"+0"`, `"-0"`,
    /// `"$0"`, `"0x0"`, `"0X0"`) after trimming whitespace and balanced outer parentheses.
    #[must_use]
    pub fn is_symbolic_clear_input(input: &str) -> bool {
        let s = strip_balanced_parens(input);
        if matches!(s, "" | "0" | "+0" | "-0" | "$0" | "0x0" | "0X0") {
            return true;
        }
        if let Some(rest) = s.strip_prefix(['+', '-']) {
            let mag = rest.trim();
            return matches!(mag, "0" | "$0" | "0x0" | "0X0");
        }
        false
    }

    /// Parses a symbolic offset input expression against `effective_addr`.
    ///
    /// # Errors
    ///
    /// Returns a diagnostic message when the base symbol is unknown or the displacement overflows `i16`.
    /// Also returns an error when 16-bit arithmetic wraps, `base + offset != effective_addr`, or a
    /// zero-page instruction receives `base > $00FF`.
    ///
    /// # Examples
    ///
    /// ```
    /// use regenerator2000_core::state::{
    ///     Addr, AppState, Label, LabelKind, LabelType, Location, OffsetAddressing, OffsetRadix,
    ///     SymbolicOffset, SymbolicOffsetBase,
    /// };
    ///
    /// let mut state = AppState::new();
    /// let loc_400 = Location::external_base(Addr(0x0400));
    /// state.labels.insert(
    ///     loc_400,
    ///     vec![Label {
    ///         name: "SCREEN_RAM".to_string(),
    ///         kind: LabelKind::User,
    ///         label_type: LabelType::Field,
    ///     }],
    /// );
    ///
    /// // Bare base symbol auto-computes `offset = $0428 - $0400 = 40`:
    /// assert_eq!(
    ///     state.parse_symbolic_offset_input(
    ///         "SCREEN_RAM",
    ///         Addr(0x0428),
    ///         OffsetAddressing::Absolute,
    ///         None,
    ///     ),
    ///     Ok(Some(SymbolicOffset {
    ///         base: SymbolicOffsetBase::Location(loc_400),
    ///         offset: 40,
    ///         radix: OffsetRadix::Decimal,
    ///     }))
    /// );
    ///
    /// // Hexadecimal displacement preserves `OffsetRadix::Hex`:
    /// assert_eq!(
    ///     state.parse_symbolic_offset_input(
    ///         "SCREEN_RAM + $28",
    ///         Addr(0x0428),
    ///         OffsetAddressing::Absolute,
    ///         None,
    ///     ),
    ///     Ok(Some(SymbolicOffset {
    ///         base: SymbolicOffsetBase::Location(loc_400),
    ///         offset: 40,
    ///         radix: OffsetRadix::Hex,
    ///     }))
    /// );
    /// ```
    pub fn parse_symbolic_offset_input(
        &self,
        input: &str,
        effective_addr: Addr,
        addressing: OffsetAddressing,
        current_scope: Option<AddrSpan>,
    ) -> Result<Option<SymbolicOffset>, String> {
        let scope_offs = current_scope.map(|s| OffsetSpan {
            start: s.start.offset_from(self.origin()),
            end: s.end.offset_from(self.origin()),
        });
        self.parse_symbolic_offset_input_inner(
            input,
            None,
            effective_addr,
            addressing,
            scope_offs,
            None,
        )
    }

    /// Parses a symbolic offset input expression against `effective_addr` in the context of
    /// `site_loc` and byte-offset `current_scope`.
    ///
    /// # Errors
    ///
    /// Returns a diagnostic message when the base symbol is unknown, ambiguous across overlays,
    /// overflows `i16`, fails to evaluate to `effective_addr`, or supplies a non-zero-page base
    /// for a zero-page instruction.
    pub fn parse_symbolic_offset_input_at(
        &self,
        site_loc: Option<Location>,
        input: &str,
        effective_addr: Addr,
        addressing: OffsetAddressing,
        current_scope: Option<OffsetSpan>,
    ) -> Result<Option<SymbolicOffset>, String> {
        self.parse_symbolic_offset_input_inner(
            input,
            site_loc,
            effective_addr,
            addressing,
            current_scope,
            None,
        )
    }

    /// Test-only range-optimized variant of [`AppState::parse_symbolic_offset_input`] sharing `cache`
    /// across consecutive addresses (production callers use
    /// [`AppState::parse_symbolic_offset_input_at_cached`]).
    #[cfg(test)]
    pub(crate) fn parse_symbolic_offset_input_cached(
        &self,
        input: &str,
        effective_addr: Addr,
        addressing: OffsetAddressing,
        current_scope: Option<AddrSpan>,
        cache: &mut SymbolicBaseCache,
    ) -> Result<Option<SymbolicOffset>, String> {
        let scope_offs = current_scope.map(|s| OffsetSpan {
            start: s.start.offset_from(self.origin()),
            end: s.end.offset_from(self.origin()),
        });
        self.parse_symbolic_offset_input_inner(
            input,
            None,
            effective_addr,
            addressing,
            scope_offs,
            Some(cache),
        )
    }

    /// Range-optimized, location-aware variant of [`AppState::parse_symbolic_offset_input_at`].
    pub(crate) fn parse_symbolic_offset_input_at_cached(
        &self,
        site_loc: Option<Location>,
        input: &str,
        effective_addr: Addr,
        addressing: OffsetAddressing,
        current_scope: Option<OffsetSpan>,
        cache: &mut SymbolicBaseCache,
    ) -> Result<Option<SymbolicOffset>, String> {
        self.parse_symbolic_offset_input_inner(
            input,
            site_loc,
            effective_addr,
            addressing,
            current_scope,
            Some(cache),
        )
    }

    fn parse_symbolic_offset_input_inner(
        &self,
        input: &str,
        site_loc: Option<Location>,
        effective_addr: Addr,
        addressing: OffsetAddressing,
        current_scope: Option<OffsetSpan>,
        cache: Option<&mut SymbolicBaseCache>,
    ) -> Result<Option<SymbolicOffset>, String> {
        if Self::is_symbolic_clear_input(input) {
            return Ok(None);
        }
        let s = strip_balanced_parens(input);

        // 1. Leading `+` or `-`: signed displacement shorthand (`"+1"`, `"-1"`, `"- $10"`).
        if let Some(sign_char) = s.chars().next().filter(|&c| c == '+' || c == '-') {
            let mag_str = s[sign_char.len_utf8()..].trim();
            let (mag, radix) = parse_unsigned_offset_literal(mag_str)?;
            if mag == 0 {
                return Ok(None);
            }
            let signed_i64 = if sign_char == '-' {
                -i64::from(mag)
            } else {
                i64::from(mag)
            };
            let offset = i16::try_from(signed_i64).map_err(|_| {
                format!("Offset '{s}' overflows signed 16-bit displacement range (-32768..=32767)")
            })?;
            let base_i32 = i32::from(effective_addr.0) - i32::from(offset);
            if !(0..=0xFFFF).contains(&base_i32) {
                return Err(format!(
                    "Offset '{s}' for ${effective_addr:04X} produces out-of-bounds base address (must lie within $0000..=$FFFF)"
                ));
            }
            let base_addr = Addr(base_i32 as u16);
            if addressing.is_zero_page() && base_addr.0 > 0x00FF {
                return Err(format!(
                    "2-byte zero-page instruction targeting ${:02X} requires a zero-page base address (<= $00FF), got ${base_addr:04X}",
                    effective_addr.0
                ));
            }
            let base = self.resolve_addr_to_symbolic_base_at(site_loc, base_addr)?;
            return Ok(Some(SymbolicOffset {
                base,
                offset,
                radix,
            }));
        }

        // 2. Binary `base +/- offset` expression.
        if let Some(op_idx) = s.find(['+', '-']) {
            let base_str = s[..op_idx].trim();
            let op_char = s.as_bytes()[op_idx] as char;
            let rhs_str = s[op_idx + 1..].trim();
            if base_str.is_empty() || rhs_str.is_empty() {
                return Err(format!("Malformed symbolic offset expression '{s}'"));
            }

            let (base, base_addr) =
                self.resolve_symbolic_base_cached(base_str, site_loc, current_scope, cache)?;
            let (mag, radix) = parse_unsigned_offset_literal(rhs_str)?;
            let signed_i64 = if op_char == '-' {
                -i64::from(mag)
            } else {
                i64::from(mag)
            };

            let eval_i64 = i64::from(base_addr.0) + signed_i64;
            if !(0..=0xFFFF).contains(&eval_i64) {
                return Err(format!(
                    "Expression '{s}' evaluates outside non-wrapping 16-bit address bounds ($0000..=$FFFF)"
                ));
            }

            let eval_addr = Addr(eval_i64 as u16);
            if eval_addr != effective_addr {
                if let Some(suggested) = SymbolicOffset::from_base_and_effective(
                    base,
                    effective_addr,
                    radix,
                    &self.address_map,
                ) {
                    let suggestion = suggested.format_expression(base_str, OffsetParentheses::Bare);
                    return Err(format!(
                        "Expression '{s}' evaluates to ${eval_addr:04X}, expected ${effective_addr:04X} (try '{suggestion}')"
                    ));
                }
                if base_addr == effective_addr {
                    return Err(format!(
                        "Expression '{s}' evaluates to ${eval_addr:04X}, expected ${effective_addr:04X}. Offset is 0. Use '' to clear."
                    ));
                }
                return Err(format!(
                    "Expression '{s}' evaluates to ${eval_addr:04X}, expected ${effective_addr:04X}"
                ));
            }

            if signed_i64 == 0 {
                return Ok(None);
            }

            let offset = i16::try_from(signed_i64).map_err(|_| {
                format!(
                    "Offset in '{s}' overflows signed 16-bit displacement range (-32768..=32767)"
                )
            })?;

            if addressing.is_zero_page() && base_addr.0 > 0x00FF {
                return Err(format!(
                    "2-byte zero-page instruction targeting ${:02X} requires a zero-page base symbol (<= $00FF), got '{base_str}' (${base_addr:04X})",
                    effective_addr.0
                ));
            }

            return Ok(Some(SymbolicOffset {
                base,
                offset,
                radix,
            }));
        }

        // 3. Bare base symbol or base address (`"SCREEN_RAM"`, `"$0400"`).
        let (base, base_addr) =
            self.resolve_symbolic_base_cached(s, site_loc, current_scope, cache)?;
        if base_addr == effective_addr {
            return Ok(None);
        }
        let diff = i32::from(effective_addr.0) - i32::from(base_addr.0);
        let offset = i16::try_from(diff).map_err(|_| {
            format!(
                "Displacement {diff} from '{s}' (${base_addr:04X}) to ${effective_addr:04X} overflows signed 16-bit range (-32768..=32767)"
            )
        })?;
        if addressing.is_zero_page() && base_addr.0 > 0x00FF {
            return Err(format!(
                "2-byte zero-page instruction targeting ${:02X} requires a zero-page base symbol (<= $00FF), got '{s}' (${base_addr:04X})",
                effective_addr.0
            ));
        }

        Ok(Some(SymbolicOffset {
            base,
            offset,
            radix: OffsetRadix::Decimal,
        }))
    }

    /// Formats `sym` into an unparenthesized assembler expression string (such as `"zp_ptr + 1"`
    /// or `"l00 + 1"`) using the active [`Formatter`](crate::disassembler::formatter::Formatter).
    #[must_use]
    pub fn format_symbolic_offset(
        &self,
        sym: SymbolicOffset,
        site_addr: Option<Addr>,
        addressing: OffsetAddressing,
    ) -> String {
        let site_loc = site_addr.and_then(|sa| {
            let cands = self
                .address_map
                .candidates_for_addr(sa, self.raw_data.len());
            match cands.as_slice() {
                &[candidate] => Some(Location::Offset(candidate.offset)),
                _ => None,
            }
        });
        self.format_symbolic_offset_at(sym, site_loc, addressing)
    }

    /// Formats `sym` into an unparenthesized assembler expression string for `site_loc`.
    #[must_use]
    pub fn format_symbolic_offset_at(
        &self,
        sym: SymbolicOffset,
        site_loc: Option<Location>,
        addressing: OffsetAddressing,
    ) -> String {
        let formatter = Disassembler::formatter(self.settings.assembler);
        if let SymbolicOffsetBase::PreLabel(rid) = sym.base {
            let name = self
                .address_map
                .region_by_id(rid)
                .and_then(|r| {
                    self.effective_pre_label(r.id)
                        .map(str::to_string)
                        .or_else(|| {
                            let addr = self.address_map.physical_addr(r.file_start);
                            Some(if addressing.is_zero_page() && addr.0 <= 0x00FF {
                                formatter.format_byte(addr.0 as u8)
                            } else {
                                formatter.format_address(addr)
                            })
                        })
                })
                .unwrap_or_else(|| formatter.format_address(Addr::ZERO));
            return sym.format_expression(&name, OffsetParentheses::Bare);
        }

        let base_loc = sym.base.to_location();
        let supports_scopes = formatter.supports_scopes();

        let scope_header_name = |s_off: usize| -> Option<String> {
            let s_loc = Location::Offset(s_off);
            let s_addr = self.address_map.offset_to_addr(s_off)?;
            (!symbols::has_active_address_offset(
                s_loc,
                &self.labels,
                &self.annotations,
                &self.address_map,
            ))
            .then(|| {
                self.labels.get(&s_loc).and_then(|v| {
                    disassembler::resolve_label(v, s_addr.0, &self.settings).map(|l| l.name.clone())
                })
            })
            .flatten()
        };

        let base_scope = supports_scopes
            .then(|| {
                base_loc
                    .offset()
                    .and_then(|off| self.enclosing_scope_for_offset(off))
            })
            .flatten();
        let base_scope_name = base_scope.and_then(|span| scope_header_name(span.start));
        let current_scope_name = supports_scopes
            .then(|| {
                site_loc
                    .and_then(Location::offset)
                    .and_then(|off| self.enclosing_scope_for_offset(off))
                    .and_then(|span| scope_header_name(span.start))
            })
            .flatten();

        let local_map = base_scope.and_then(|span| {
            if span.start >= self.raw_data.len() {
                return None;
            }
            let clamped_end = span.end.min(self.raw_data.len().saturating_sub(1));
            Some(symbols::compute_local_label_names_in_range(
                &self.disassembler.opcodes,
                &self.raw_data,
                &self.address_map,
                &self.labels,
                &self.annotations,
                span.start,
                clamped_end,
                formatter,
            ))
        });

        let mut scope_map = ScopeNameMap::default();
        if let (Some(span), Some(sname)) = (base_scope, base_scope_name) {
            scope_map.insert_range(span.start, span.end, sname);
        }

        let sys_fallback = self
            .labels
            .get(&base_loc)
            .is_none_or(Vec::is_empty)
            .then(|| {
                let is_base_space = match base_loc {
                    Location::Offset(off) => self.address_map.region_at_offset(off).is_none(),
                    Location::External { space, .. } => space == ExternalSpace::Base,
                    Location::PreLabel(_) => false,
                };
                is_base_space
                    .then(|| {
                        let eff = self.effective_labels_at_location(base_loc);
                        (!eff.is_empty()).then(|| BTreeMap::from([(base_loc, eff.to_vec())]))
                    })
                    .flatten()
            })
            .flatten();
        let labels_for_base = sys_fallback.as_ref().unwrap_or(&self.labels);

        let current_scope_vars = site_loc
            .and_then(Location::offset)
            .filter(|_| formatter.supports_scopes())
            .and_then(|off| self.annotations.enclosing_scope_start(off))
            .and_then(|start| self.annotations.scope_vars(start));

        symbols::format_symbolic_offset_expr(
            sym,
            &self.address_map,
            labels_for_base,
            &self.settings,
            &self.annotations,
            local_map.as_ref(),
            (!scope_map.is_empty()).then_some(&scope_map),
            current_scope_name.as_deref(),
            current_scope_vars,
            formatter.scope_resolution_separator(),
            formatter.local_label_prefix(),
            OffsetParentheses::Bare,
            |b_addr| {
                if addressing.is_zero_page() && b_addr.0 <= 0x00FF {
                    formatter.format_byte(b_addr.0 as u8)
                } else {
                    formatter.format_address(b_addr)
                }
            },
        )
    }

    /// Resolves `addr` to a [`Location`] relative to optional `site_loc`, honoring
    /// same-region priority and pinned `target_region`.
    #[must_use]
    pub(crate) fn resolve_location_from_site(
        &self,
        site_loc: Option<Location>,
        addr: Addr,
    ) -> Option<Location> {
        match self.resolve_site_resolution_target(site_loc, None, addr) {
            ResolutionTarget::Location(loc) => Some(loc),
            ResolutionTarget::Ambiguous(_) => None,
        }
    }

    /// Resolves `target_addr` relative to an optional `site_loc` and optional `pinned_override`,
    /// distinguishing normal locations, region pre-labels, and unpinned ambiguous overlays.
    #[must_use]
    pub(crate) fn resolve_site_resolution_target(
        &self,
        site_loc: Option<Location>,
        pinned_override: Option<TargetSpace>,
        target_addr: Addr,
    ) -> ResolutionTarget {
        if let Some(site) = site_loc {
            if let Location::External {
                space: ExternalSpace::Isolated(rid),
                ..
            } = site
            {
                let loc = self
                    .address_map
                    .region_by_id(rid)
                    .and_then(|r| r.addr_to_offset(target_addr))
                    .map_or_else(
                        || Location::external_isolated(target_addr, rid),
                        Location::Offset,
                    );
                return ResolutionTarget::Location(loc);
            }
            let target_pin = pinned_override
                .or_else(|| self.annotations.get(site).and_then(|e| e.target_region));
            return self.address_map.resolve_target(
                site.offset(),
                target_addr,
                target_pin,
                self.raw_data.len(),
            );
        }
        let candidates = self
            .address_map
            .candidates_for_addr(target_addr, self.raw_data.len());
        match candidates.as_slice() {
            [] => ResolutionTarget::Location(Location::external_base(target_addr)),
            &[candidate] => ResolutionTarget::Location(Location::Offset(candidate.offset)),
            _ => ResolutionTarget::Ambiguous(candidates.iter().map(|c| c.space).collect()),
        }
    }

    /// Returns the pinned [`TargetSpace`] for `site`, checking both `site_location` and any
    /// split-table `second_pair_location`.
    #[must_use]
    pub(crate) fn pinned_target_region_for_site(
        &self,
        site: &OperandTargetSite,
    ) -> Option<TargetSpace> {
        self.annotations
            .get(site.site_location)
            .and_then(|e| e.target_region)
            .or_else(|| {
                site.second_pair_location
                    .and_then(|s| self.annotations.get(s))
                    .and_then(|e| e.target_region)
            })
    }

    /// Resolves `target_addr` from `site_loc` for Tier 2 global `address_offset` targets, rejecting
    /// region pre-labels and unpinned ambiguous overlay targets.
    fn resolve_site_target_location(
        &self,
        site_loc: Location,
        pinned_override: Option<TargetSpace>,
        target_addr: Addr,
    ) -> Result<Location, SymbolicOffsetPlanError> {
        match self.resolve_site_resolution_target(Some(site_loc), pinned_override, target_addr) {
            ResolutionTarget::Location(Location::PreLabel(rid)) => {
                Err(SymbolicOffsetPlanError::Message(format!(
                    "Global address offset cannot target region pre-label R{}; use an operand offset instead",
                    rid.0
                )))
            }
            ResolutionTarget::Location(loc) => Ok(loc),
            ResolutionTarget::Ambiguous(spaces) => Err(SymbolicOffsetPlanError::AmbiguousTarget {
                addr: target_addr,
                spaces,
            }),
        }
    }

    /// Resolves whether `scope: "auto"` over an internal byte-offset span targets Tier 1
    /// (`Operand`) or Tier 2 (`Address`).
    #[cfg(feature = "mcp")]
    #[must_use]
    pub(crate) fn resolve_auto_symbolic_scope_for_offset_span(
        &self,
        start_offset: usize,
        end_offset: usize,
        is_clear: bool,
        extracted_targets: &[OperandTargetSite],
    ) -> SymbolicTargetTier {
        if is_clear && start_offset == end_offset {
            let start_loc = Location::Offset(start_offset);
            let has_tier1 = self
                .annotations
                .get(start_loc)
                .and_then(|e| e.operand_offset)
                .is_some()
                || extracted_targets.first().is_some_and(|t| {
                    self.annotations
                        .get(t.site_location)
                        .and_then(|e| e.operand_offset)
                        .is_some()
                        || t.second_pair_location
                            .and_then(|s| self.annotations.get(s))
                            .and_then(|e| e.operand_offset)
                            .is_some()
                });
            let has_tier2 = self
                .annotations
                .get(start_loc)
                .and_then(|e| e.address_offset)
                .is_some()
                || extracted_targets.iter().any(|t| {
                    let pinned = self.pinned_target_region_for_site(t);
                    matches!(
                        self.address_map.resolve_target(
                            t.site_location.offset(),
                            t.raw_target,
                            pinned,
                            self.raw_data.len(),
                        ),
                        ResolutionTarget::Location(target_loc)
                            if symbols::has_active_address_offset(
                                target_loc,
                                &self.labels,
                                &self.annotations,
                                &self.address_map,
                            )
                    )
                });
            if has_tier1 {
                return SymbolicTargetTier::Operand;
            }
            if has_tier2 {
                return SymbolicTargetTier::Address;
            }
        }
        if extracted_targets.is_empty() {
            SymbolicTargetTier::Address
        } else {
            SymbolicTargetTier::Operand
        }
    }

    /// Returns `true` when clearing a single offset/address in Tier 2 (`scope: "address"`)
    /// targets the site location directly rather than its referenced operand targets.
    #[cfg(feature = "mcp")]
    #[must_use]
    pub(crate) fn should_clear_direct_address_offset(
        &self,
        single_loc: Location,
        extracted_targets: &[OperandTargetSite],
    ) -> bool {
        self.annotations
            .get(single_loc)
            .and_then(|e| e.address_offset)
            .is_some()
            && extracted_targets.iter().all(|t| {
                let pinned = self.pinned_target_region_for_site(t);
                match self.address_map.resolve_target(
                    t.site_location.offset(),
                    t.raw_target,
                    pinned,
                    self.raw_data.len(),
                ) {
                    ResolutionTarget::Location(target_loc) => self
                        .annotations
                        .get(target_loc)
                        .and_then(|e| e.address_offset)
                        .is_none(),
                    _ => true,
                }
            })
    }

    /// Plans Tier 1 `operand_offset` updates across `targets`, including split-table pair clearing
    /// and zero-displacement policy enforcement.
    pub(crate) fn plan_operand_target_updates(
        &self,
        targets: &[OperandTargetSite],
        spec: &SymbolicOffsetEvalSpec<'_>,
        span_desc: &str,
        base_cache: &mut SymbolicBaseCache,
    ) -> Result<SymbolicOffsetPlan, SymbolicOffsetPlanError> {
        let is_multi_sites = targets.len() > 1;
        let mut applied_site_count = 0usize;
        let mut updates = Vec::with_capacity(targets.len() * 2);

        for t in targets {
            let scope = t
                .site_location
                .offset()
                .and_then(|off| self.enclosing_scope_for_offset(off));
            let parsed = spec.evaluate_at_cached(
                self,
                Some(t.site_location),
                t.raw_target,
                OffsetAddressing::from_zero_page(t.is_zero_page_mode),
                scope,
                base_cache,
            )?;

            if !spec.is_clear
                && parsed.is_none()
                && spec.zero_displacement == ZeroDisplacementPolicy::SkipOrReject
            {
                if is_multi_sites {
                    continue;
                }
                return Err(SymbolicOffsetPlanError::Message(format!(
                    "Base matches target address ${:04X} with offset 0. Pass 'offset': 0 or 'expression': '' to clear.",
                    t.raw_target.0
                )));
            }

            applied_site_count += 1;
            updates.push(SymbolicOffsetUpdate {
                location: t.site_location,
                offset: parsed,
            });

            if let Some(second_loc) = t.second_pair_location
                && second_loc != t.site_location
                && self
                    .annotations
                    .get(second_loc)
                    .and_then(|e| e.operand_offset)
                    .is_some()
            {
                updates.push(SymbolicOffsetUpdate {
                    location: second_loc,
                    offset: None,
                });
            }
        }

        if !spec.is_clear && applied_site_count == 0 {
            return Err(SymbolicOffsetPlanError::Message(format!(
                "Base matches every target in {span_desc} with offset 0."
            )));
        }

        let is_clear = spec.is_clear
            || (targets.len() == 1 && updates.first().is_some_and(|u| u.offset.is_none()));
        Ok(SymbolicOffsetPlan::Operand {
            updates,
            site_count: applied_site_count,
            is_clear,
        })
    }

    /// Plans Tier 1 `operand_offset` updates across an in-binary offset span `[start_off..=end_off]`,
    /// handling empty target sets (single-site clear fallback and word-table hints).
    pub(crate) fn plan_operand_offset_range(
        &self,
        start_off: usize,
        end_off: usize,
        extracted_targets: &[OperandTargetSite],
        spec: &SymbolicOffsetEvalSpec<'_>,
        span_desc: &str,
        base_cache: &mut SymbolicBaseCache,
    ) -> Result<SymbolicOffsetPlan, SymbolicOffsetPlanError> {
        if extracted_targets.is_empty() {
            if spec.is_clear
                && start_off == end_off
                && self
                    .annotations
                    .get(Location::Offset(start_off))
                    .and_then(|e| e.operand_offset)
                    .is_some()
            {
                return Ok(SymbolicOffsetPlan::Operand {
                    updates: vec![SymbolicOffsetUpdate {
                        location: Location::Offset(start_off),
                        offset: None,
                    }],
                    site_count: 1,
                    is_clear: true,
                });
            }
            let has_word_block = self.block_types.get(start_off..=end_off).is_some_and(|s| {
                s.iter().any(|b| {
                    matches!(
                        b,
                        BlockType::DataWord | BlockType::LoHiWord | BlockType::HiLoWord
                    )
                })
            });
            let hint = if has_word_block {
                " (region contains word block types; for RTS or displaced pointer tables, set data_type to 'address', 'lo_hi_address', or 'hi_lo_address' first)"
            } else {
                ""
            };
            return Err(SymbolicOffsetPlanError::Message(format!(
                "No instruction operands or address table entries found in {span_desc}{hint}"
            )));
        }

        self.plan_operand_target_updates(extracted_targets, spec, span_desc, base_cache)
    }

    /// Plans deduplicated Tier 2 `address_offset` updates across `targets`, resolving pinned
    /// overlays (including split-table `second_pair_location` pins) and collecting site locations
    /// for shadowing Tier 1 cleanup.
    pub(crate) fn plan_global_target_updates(
        &self,
        targets: &[OperandTargetSite],
        spec: &SymbolicOffsetEvalSpec<'_>,
        span_desc: &str,
        base_cache: &mut SymbolicBaseCache,
    ) -> Result<SymbolicOffsetPlan, SymbolicOffsetPlanError> {
        struct GlobalTargetRequest {
            raw_target: Addr,
            site_loc: Location,
            is_zero_page: bool,
        }

        let mut target_reqs: BTreeMap<Location, GlobalTargetRequest> = BTreeMap::new();
        let mut site_locations = Vec::with_capacity(targets.len() * 2);
        for t in targets {
            let pinned = self.pinned_target_region_for_site(t);
            let target_loc =
                self.resolve_site_target_location(t.site_location, pinned, t.raw_target)?;
            let is_zero_page = t.is_zero_page_mode || t.raw_target.0 <= 0x00FF;
            target_reqs
                .entry(target_loc)
                .and_modify(|existing| existing.is_zero_page |= is_zero_page)
                .or_insert(GlobalTargetRequest {
                    raw_target: t.raw_target,
                    site_loc: t.site_location,
                    is_zero_page,
                });
            site_locations.push(t.site_location);
            if let Some(second_loc) = t.second_pair_location {
                site_locations.push(second_loc);
            }
        }

        let is_multi_targets = target_reqs.len() > 1;
        let mut updates = Vec::with_capacity(target_reqs.len());
        for (target_loc, target_req) in target_reqs {
            let scope = target_req
                .site_loc
                .offset()
                .and_then(|off| self.enclosing_scope_for_offset(off))
                .or_else(|| {
                    target_loc
                        .offset()
                        .and_then(|off| self.enclosing_scope_for_offset(off))
                });
            let parsed = spec.evaluate_at_cached(
                self,
                Some(target_loc),
                target_req.raw_target,
                OffsetAddressing::from_zero_page(target_req.is_zero_page),
                scope,
                base_cache,
            )?;
            if !spec.is_clear && parsed.is_none() {
                if is_multi_targets {
                    continue;
                }
                if spec.zero_displacement == ZeroDisplacementPolicy::SkipOrReject {
                    return Err(SymbolicOffsetPlanError::Message(format!(
                        "Base matches target address ${:04X} with offset 0. Pass 'offset': 0 or 'expression': '' to clear.",
                        target_req.raw_target.0
                    )));
                }
            }
            updates.push(SymbolicOffsetUpdate {
                location: target_loc,
                offset: parsed,
            });
        }

        if !spec.is_clear && updates.is_empty() {
            return Err(SymbolicOffsetPlanError::Message(format!(
                "Base matches every address in {span_desc} with offset 0."
            )));
        }

        Ok(SymbolicOffsetPlan::Address {
            updates,
            site_locations,
            is_clear: spec.is_clear,
        })
    }

    /// Plans direct Tier 2 `address_offset` updates over every addressable byte in
    /// `[start_off..=end_off]`.
    pub(crate) fn plan_direct_offset_range_address_updates(
        &self,
        start_off: usize,
        end_off: usize,
        spec: &SymbolicOffsetEvalSpec<'_>,
        span_desc: &str,
        base_cache: &mut SymbolicBaseCache,
    ) -> Result<SymbolicOffsetPlan, SymbolicOffsetPlanError> {
        let mut items = Vec::with_capacity(end_off - start_off + 1);
        for off in start_off..=end_off {
            if let Some(addr) = self.address_map.offset_to_addr(off) {
                items.push((
                    Location::Offset(off),
                    addr,
                    self.enclosing_scope_for_offset(off),
                ));
            }
        }
        let is_multi = match spec.zero_displacement {
            ZeroDisplacementPolicy::Clear => start_off < end_off,
            ZeroDisplacementPolicy::SkipOrReject => items.len() > 1,
        };
        let mut updates = Vec::with_capacity(items.len());
        for (loc, addr, scope) in items {
            let parsed = spec.evaluate_at_cached(
                self,
                Some(loc),
                addr,
                OffsetAddressing::for_address(addr),
                scope,
                base_cache,
            )?;
            if !spec.is_clear && parsed.is_none() {
                if is_multi {
                    continue;
                }
                if spec.zero_displacement == ZeroDisplacementPolicy::SkipOrReject {
                    return Err(SymbolicOffsetPlanError::Message(format!(
                        "Base matches target address ${:04X} with offset 0. Pass 'offset': 0 or 'expression': '' to clear.",
                        addr.0
                    )));
                }
            }
            updates.push(SymbolicOffsetUpdate {
                location: loc,
                offset: parsed,
            });
        }

        if !spec.is_clear
            && spec.zero_displacement == ZeroDisplacementPolicy::SkipOrReject
            && updates.is_empty()
        {
            return Err(SymbolicOffsetPlanError::Message(format!(
                "Base matches every address in {span_desc} with offset 0."
            )));
        }

        Ok(SymbolicOffsetPlan::Address {
            updates,
            site_locations: Vec::new(),
            is_clear: spec.is_clear,
        })
    }

    /// Plans direct Tier 2 `address_offset` updates across an external address range
    /// `start_addr..=end_addr` in `space`.
    pub(crate) fn plan_external_range_address_updates(
        &self,
        start_addr: Addr,
        end_addr: Addr,
        space: ExternalSpace,
        spec: &SymbolicOffsetEvalSpec<'_>,
        span_desc: &str,
        base_cache: &mut SymbolicBaseCache,
    ) -> Result<SymbolicOffsetPlan, SymbolicOffsetPlanError> {
        let is_multi = start_addr < end_addr;
        let mut updates = Vec::with_capacity(usize::from(end_addr.0 - start_addr.0) + 1);
        for addr_u16 in start_addr.0..=end_addr.0 {
            let addr = Addr(addr_u16);
            let loc = Location::External { addr, space };
            let parsed = spec.evaluate_at_cached(
                self,
                Some(loc),
                addr,
                OffsetAddressing::for_address(addr),
                None,
                base_cache,
            )?;
            if !spec.is_clear && parsed.is_none() {
                if is_multi {
                    continue;
                }
                if spec.zero_displacement == ZeroDisplacementPolicy::SkipOrReject {
                    return Err(SymbolicOffsetPlanError::Message(format!(
                        "Base matches target address ${:04X} with offset 0. Pass 'offset': 0 or 'expression': '' to clear.",
                        addr.0
                    )));
                }
            }
            updates.push(SymbolicOffsetUpdate {
                location: loc,
                offset: parsed,
            });
        }

        if !spec.is_clear
            && spec.zero_displacement == ZeroDisplacementPolicy::SkipOrReject
            && updates.is_empty()
        {
            return Err(SymbolicOffsetPlanError::Message(format!(
                "Base matches every address in {span_desc} with offset 0."
            )));
        }

        Ok(SymbolicOffsetPlan::Address {
            updates,
            site_locations: Vec::new(),
            is_clear: spec.is_clear,
        })
    }

    /// Checks `req` against `self` and produces the exact Tier 1 or Tier 2 [`SymbolicOffsetPlan`].
    pub(crate) fn plan_symbolic_offset_submission(
        &self,
        req: &SymbolicOffsetSubmission<'_>,
    ) -> Result<SymbolicOffsetPlan, SymbolicOffsetPlanError> {
        let spec = SymbolicOffsetEvalSpec::from_tui_input(req.input);

        match (req.offset_range, req.address_range) {
            (None, None) => {
                let site_loc = req.site_location.or_else(|| {
                    req.site_address
                        .map(|sa| self.addr_to_location_fallback(sa))
                });
                if !req.is_global {
                    let Some(site) = site_loc else {
                        return Err(SymbolicOffsetPlanError::Message(
                            "Operand-only symbolic offset requires an instruction or table site"
                                .to_string(),
                        ));
                    };
                    let scope = site
                        .offset()
                        .and_then(|off| self.enclosing_scope_for_offset(off));
                    let parsed = self
                        .parse_symbolic_offset_input_at(
                            Some(site),
                            req.input,
                            req.target_address,
                            OffsetAddressing::from_zero_page(req.is_zero_page_mode),
                            scope,
                        )
                        .map_err(SymbolicOffsetPlanError::Message)?;
                    let mut updates = Vec::with_capacity(2);
                    if let Some(pc) = site.offset()
                        && let Some(pair) = self.split_table_pair_at_offset(pc)
                    {
                        let first_loc = Location::Offset(pair.first_off);
                        let second_loc = Location::Offset(pair.second_off);
                        updates.push(SymbolicOffsetUpdate {
                            location: first_loc,
                            offset: parsed,
                        });
                        if second_loc != first_loc
                            && self
                                .annotations
                                .get(second_loc)
                                .and_then(|e| e.operand_offset)
                                .is_some()
                        {
                            updates.push(SymbolicOffsetUpdate {
                                location: second_loc,
                                offset: None,
                            });
                        }
                    } else {
                        updates.push(SymbolicOffsetUpdate {
                            location: site,
                            offset: parsed,
                        });
                    }
                    return Ok(SymbolicOffsetPlan::Operand {
                        updates,
                        site_count: 1,
                        is_clear: parsed.is_none(),
                    });
                }

                let target_loc = if let Some(loc) = req.target_location {
                    loc
                } else if let Some(site) = site_loc {
                    self.resolve_site_target_location(site, None, req.target_address)?
                } else {
                    self.base_location_for_addr(req.target_address)
                };
                let scope = site_loc
                    .and_then(Location::offset)
                    .and_then(|off| self.enclosing_scope_for_offset(off))
                    .or_else(|| {
                        target_loc
                            .offset()
                            .and_then(|off| self.enclosing_scope_for_offset(off))
                    });
                let parsed = self
                    .parse_symbolic_offset_input_at(
                        site_loc.or(Some(target_loc)),
                        req.input,
                        req.target_address,
                        OffsetAddressing::from_zero_page(
                            req.is_zero_page_mode || req.target_address.0 <= 0x00FF,
                        ),
                        scope,
                    )
                    .map_err(SymbolicOffsetPlanError::Message)?;
                Ok(SymbolicOffsetPlan::Address {
                    updates: vec![SymbolicOffsetUpdate {
                        location: target_loc,
                        offset: parsed,
                    }],
                    site_locations: site_loc.into_iter().collect(),
                    is_clear: parsed.is_none(),
                })
            }
            (Some(span), _) => {
                let (start_off, end_off) = (span.start, span.end);
                if start_off > end_off || end_off >= self.raw_data.len() {
                    return Err(SymbolicOffsetPlanError::Message(format!(
                        "Invalid symbolic offset byte range +${start_off:04X}..=+${end_off:04X}"
                    )));
                }
                let span_desc = format!("+${start_off:04X}..=+${end_off:04X}");
                let mut base_cache = SymbolicBaseCache::default();
                let targets = self.effective_targets_with_pair_in_offset_range(start_off, end_off);

                if !req.is_global {
                    return self.plan_operand_offset_range(
                        start_off,
                        end_off,
                        &targets,
                        &spec,
                        &span_desc,
                        &mut base_cache,
                    );
                }

                if (req.site_location.is_some() || req.site_address.is_some())
                    && !targets.is_empty()
                {
                    return self.plan_global_target_updates(
                        &targets,
                        &spec,
                        &span_desc,
                        &mut base_cache,
                    );
                }

                self.plan_direct_offset_range_address_updates(
                    start_off,
                    end_off,
                    &spec,
                    &span_desc,
                    &mut base_cache,
                )
            }
            (None, Some((start_addr, end_addr))) => {
                if start_addr > end_addr {
                    return Err(SymbolicOffsetPlanError::Message(format!(
                        "Invalid symbolic offset range ${start_addr:04X}..=${end_addr:04X}"
                    )));
                }
                let span_desc = format!("${start_addr:04X}..=${end_addr:04X}");
                let mut base_cache = SymbolicBaseCache::default();

                if !req.is_global {
                    if self.is_external(start_addr) || self.is_external(end_addr) {
                        return Err(SymbolicOffsetPlanError::Message(format!(
                            "Operand scope requires addresses inside loaded binary range, got {span_desc}"
                        )));
                    }
                    let targets = self.effective_targets_with_pair_in_range(start_addr, end_addr);
                    if targets.is_empty() {
                        return Err(SymbolicOffsetPlanError::Message(format!(
                            "No instruction operands or address table entries found in {span_desc}"
                        )));
                    }
                    return self.plan_operand_target_updates(
                        &targets,
                        &spec,
                        &span_desc,
                        &mut base_cache,
                    );
                }

                if req.site_address.is_some()
                    && !self.is_external(start_addr)
                    && !self.is_external(end_addr)
                {
                    let targets = self.effective_targets_with_pair_in_range(start_addr, end_addr);
                    if !targets.is_empty() {
                        return self.plan_global_target_updates(
                            &targets,
                            &spec,
                            &span_desc,
                            &mut base_cache,
                        );
                    }
                }

                if let Some(Location::External { space, .. }) = req.target_location {
                    return self.plan_external_range_address_updates(
                        start_addr,
                        end_addr,
                        space,
                        &spec,
                        &span_desc,
                        &mut base_cache,
                    );
                }

                let is_multi_range = start_addr < end_addr;
                let mut updates = Vec::with_capacity(usize::from(end_addr.0 - start_addr.0) + 1);
                for addr_u16 in start_addr.0..=end_addr.0 {
                    let addr = Addr(addr_u16);
                    let loc = self.addr_to_location_fallback(addr);
                    let scope = loc
                        .offset()
                        .and_then(|off| self.enclosing_scope_for_offset(off));
                    let parsed = spec.evaluate_at_cached(
                        self,
                        Some(loc),
                        addr,
                        OffsetAddressing::for_address(addr),
                        scope,
                        &mut base_cache,
                    )?;
                    if is_multi_range && !spec.is_clear && parsed.is_none() {
                        continue;
                    }
                    updates.push(SymbolicOffsetUpdate {
                        location: loc,
                        offset: parsed,
                    });
                }

                Ok(SymbolicOffsetPlan::Address {
                    updates,
                    site_locations: Vec::new(),
                    is_clear: spec.is_clear,
                })
            }
        }
    }

    /// Returns effective labels bound directly to `loc`, falling back to `system_labels` only
    /// when `loc` belongs to Base Space.
    #[must_use]
    pub(super) fn effective_labels_at_location(&self, loc: Location) -> &[Label] {
        if let Some(v) = self.labels.get(&loc).filter(|v| !v.is_empty()) {
            return v.as_slice();
        }
        let base_addr = match loc {
            Location::Offset(off) => {
                if self.address_map.region_at_offset(off).is_some() {
                    return &[];
                }
                self.address_map.offset_to_addr(off)
            }
            Location::External {
                addr,
                space: ExternalSpace::Base,
            } => Some(addr),
            Location::External {
                space: ExternalSpace::Isolated(_),
                ..
            }
            | Location::PreLabel(_) => None,
        };
        if let Some(addr) = base_addr
            && !self.excluded_addresses.contains(&addr)
            && !self.user_excluded_addresses.contains(&loc)
            && let Some(sys_v) = self.system_labels.get(&addr).filter(|v| !v.is_empty())
        {
            return sys_v.as_slice();
        }
        &[]
    }

    /// Suggests a [`SymbolicOffsetSuggestion`] for `effective_addr` (optionally referenced from
    /// `site_addr`).
    #[must_use]
    pub fn suggest_symbolic_offset(
        &self,
        site_addr: Option<Addr>,
        effective_addr: Addr,
        addressing: OffsetAddressing,
    ) -> SymbolicOffsetSuggestion {
        let site_loc = site_addr.and_then(|site| {
            let candidates = self
                .address_map
                .candidates_for_addr(site, self.raw_data.len());
            match candidates.as_slice() {
                &[candidate] => Some(Location::Offset(candidate.offset)),
                _ => None,
            }
        });
        self.suggest_symbolic_offset_at(site_loc, effective_addr, addressing)
    }

    /// Suggests a [`SymbolicOffsetSuggestion`] for `effective_addr` at explicit `site_loc`.
    #[must_use]
    pub fn suggest_symbolic_offset_at(
        &self,
        site_loc: Option<Location>,
        effective_addr: Addr,
        addressing: OffsetAddressing,
    ) -> SymbolicOffsetSuggestion {
        if let Some(site_loc) = site_loc {
            let tier1 = self
                .annotations
                .get(site_loc)
                .and_then(|e| e.operand_offset)
                .filter(|sym| {
                    sym.matches_target(effective_addr, &self.address_map)
                        && (!addressing.is_zero_page()
                            || sym
                                .base_addr(&self.address_map)
                                .is_some_and(|a| a.0 <= 0x00FF))
                })
                .or_else(|| {
                    site_loc
                        .offset()
                        .and_then(|pc| self.split_table_pair_at_offset(pc))
                        .and_then(|pair| {
                            let first_loc = Location::Offset(pair.first_off);
                            let second_loc = Location::Offset(pair.second_off);
                            self.annotations
                                .get(first_loc)
                                .and_then(|e| e.operand_offset)
                                .or_else(|| {
                                    self.annotations
                                        .get(second_loc)
                                        .and_then(|e| e.operand_offset)
                                })
                                .filter(|sym| {
                                    sym.matches_target(effective_addr, &self.address_map)
                                        && (!addressing.is_zero_page()
                                            || sym
                                                .base_addr(&self.address_map)
                                                .is_some_and(|a| a.0 <= 0x00FF))
                                })
                        })
                });
            if let Some(sym) = tier1 {
                return SymbolicOffsetSuggestion {
                    expression: self.format_symbolic_offset_at(sym, Some(site_loc), addressing),
                    default_is_global: false,
                };
            }
        }

        let eff_loc_opt = self.resolve_location_from_site(site_loc, effective_addr);

        if let Some(eff_loc) = eff_loc_opt
            && symbols::has_active_address_offset(
                eff_loc,
                &self.labels,
                &self.annotations,
                &self.address_map,
            )
            && let Some(sym) = self
                .annotations
                .get(eff_loc)
                .and_then(|e| e.address_offset)
                .filter(|sym| {
                    sym.matches_target(effective_addr, &self.address_map)
                        && (!addressing.is_zero_page()
                            || sym
                                .base_addr(&self.address_map)
                                .is_some_and(|a| a.0 <= 0x00FF))
                })
        {
            return SymbolicOffsetSuggestion {
                expression: self.format_symbolic_offset_at(sym, site_loc, addressing),
                default_is_global: true,
            };
        }

        let is_code_memory_site = site_loc.and_then(Location::offset).is_some_and(|pc| {
            if self.block_types.get(pc) != Some(&BlockType::Code) {
                return false;
            }
            self.raw_data
                .get(pc)
                .and_then(|&b| self.disassembler.opcodes.get(usize::from(b)))
                .and_then(|op| op.as_ref())
                .is_some_and(|op| op.mode != AddressingMode::Immediate)
        });

        let site_region = site_loc.and_then(|loc| self.region_for_location(loc));
        let is_outward_isolated = site_region.is_some_and(|r| r.disallow_outward);

        let resolve_cand_loc =
            |addr: Addr| -> Option<Location> { self.resolve_location_from_site(site_loc, addr) };
        let has_unsuppressed_label = |addr: Addr| -> bool {
            let Some(loc) = resolve_cand_loc(addr) else {
                return false;
            };
            !self.effective_labels_at_location(loc).is_empty()
                && !symbols::has_active_address_offset(
                    loc,
                    &self.labels,
                    &self.annotations,
                    &self.address_map,
                )
        };
        let has_user_or_system_label_at_loc = |loc: Location| -> bool {
            !symbols::has_active_address_offset(
                loc,
                &self.labels,
                &self.annotations,
                &self.address_map,
            ) && self
                .effective_labels_at_location(loc)
                .iter()
                .any(|l| matches!(l.kind, LabelKind::User | LabelKind::System))
        };
        let has_user_or_system_label = |addr: Addr| -> bool {
            resolve_cand_loc(addr).is_some_and(has_user_or_system_label_at_loc)
        };

        let plus1_pre_label = (!is_outward_isolated && effective_addr.0 < 0xFFFF)
            .then(|| Addr(effective_addr.0 + 1))
            .filter(|&cand| !addressing.is_zero_page() || cand.0 <= 0x00FF)
            .and_then(|cand| {
                self.address_map
                    .regions()
                    .iter()
                    .find(|r| {
                        self.effective_pre_label(r.id).is_some()
                            && self.address_map.checked_physical_addr(r.file_start) == Some(cand)
                    })
                    .map(|r| SymbolicOffset {
                        base: SymbolicOffsetBase::PreLabel(r.id),
                        offset: -1,
                        radix: OffsetRadix::Decimal,
                    })
            });

        let plus1_candidate = plus1_pre_label.or_else(|| {
            (effective_addr.0 < 0xFFFF)
                .then(|| Addr(effective_addr.0 + 1))
                .filter(|&cand| {
                    (!addressing.is_zero_page() || cand.0 <= 0x00FF) && has_unsuppressed_label(cand)
                })
                .and_then(|cand| {
                    resolve_cand_loc(cand).map(|loc| SymbolicOffset {
                        base: SymbolicOffsetBase::Location(loc),
                        offset: -1,
                        radix: OffsetRadix::Decimal,
                    })
                })
        });

        let loc_in_isolated_region = |loc: Location, rid: RegionId| -> bool {
            match loc {
                Location::Offset(off) => self
                    .address_map
                    .region_at_offset(off)
                    .is_some_and(|r| r.id == rid),
                Location::External {
                    space: ExternalSpace::Isolated(r),
                    ..
                } => r == rid,
                Location::External {
                    space: ExternalSpace::Base,
                    ..
                }
                | Location::PreLabel(_) => false,
            }
        };

        let site_region_id = site_region.map(|r| r.id);
        let prev_from_labels = self
            .labels
            .iter()
            .filter(|&(&loc, _)| {
                if let Some(region) = site_region
                    && is_outward_isolated
                {
                    return loc_in_isolated_region(loc, region.id);
                }
                match loc {
                    Location::External {
                        space: ExternalSpace::Isolated(_),
                        ..
                    }
                    | Location::PreLabel(_) => false,
                    Location::Offset(off) => self
                        .address_map
                        .region_at_offset(off)
                        .is_none_or(|r| !r.disallow_inward || site_region_id == Some(r.id)),
                    Location::External {
                        space: ExternalSpace::Base,
                        ..
                    } => true,
                }
            })
            .filter_map(|(&loc, _)| {
                let cand = self.location_to_addr(loc)?;
                if cand < effective_addr
                    && effective_addr.0 - cand.0 <= 0x0400
                    && (!addressing.is_zero_page() || cand.0 <= 0x00FF)
                    && has_user_or_system_label_at_loc(loc)
                {
                    let same_region = site_region_id.is_some_and(|rid| {
                        self.region_for_location(loc).is_some_and(|r| r.id == rid)
                    });
                    Some((cand, same_region, loc))
                } else {
                    None
                }
            })
            .max_by_key(|&(cand, same_region, _)| (cand, same_region))
            .map(|(cand, _, loc)| (cand, loc));
        let prev_from_system = (!is_outward_isolated)
            .then(|| {
                self.system_labels
                    .range(..effective_addr)
                    .rev()
                    .map(|(&cand, _)| cand)
                    .take_while(|&cand| effective_addr.0 - cand.0 <= 0x0400)
                    .find_map(|cand| {
                        let loc = resolve_cand_loc(cand)?;
                        let is_base_loc = match loc {
                            Location::Offset(off) => {
                                self.address_map.region_at_offset(off).is_none()
                            }
                            Location::External {
                                space: ExternalSpace::Base,
                                ..
                            } => true,
                            Location::External {
                                space: ExternalSpace::Isolated(_),
                                ..
                            }
                            | Location::PreLabel(_) => false,
                        };
                        (is_base_loc
                            && (!addressing.is_zero_page() || cand.0 <= 0x00FF)
                            && has_user_or_system_label_at_loc(loc))
                        .then_some((cand, loc))
                    })
            })
            .flatten();
        let prev_label_cand = prev_from_labels
            .into_iter()
            .chain(prev_from_system)
            .max_by_key(|&(cand, _)| cand)
            .map(|(cand, loc)| (cand, SymbolicOffsetBase::Location(loc)));
        let prev_pre_label_cand = (!is_outward_isolated)
            .then(|| {
                self.address_map
                    .regions()
                    .iter()
                    .filter(|r| self.effective_pre_label(r.id).is_some())
                    .filter_map(|r| {
                        self.address_map
                            .checked_physical_addr(r.file_start)
                            .map(|phys| (phys, r.id))
                    })
                    .filter(|&(cand, _)| {
                        cand < effective_addr
                            && effective_addr.0 - cand.0 <= 0x0400
                            && (!addressing.is_zero_page() || cand.0 <= 0x00FF)
                    })
                    .max_by_key(|&(cand, _)| cand)
                    .map(|(cand, rid)| (cand, SymbolicOffsetBase::PreLabel(rid)))
            })
            .flatten();
        let prev_user_sys_candidate = [prev_label_cand, prev_pre_label_cand]
            .into_iter()
            .flatten()
            .max_by_key(|&(cand, _)| cand)
            .and_then(|(_, base)| {
                SymbolicOffset::from_base_and_effective(
                    base,
                    effective_addr,
                    OffsetRadix::Decimal,
                    &self.address_map,
                )
            });

        let prev_adj_auto_candidate = (effective_addr.0 > 0)
            .then(|| Addr(effective_addr.0 - 1))
            .filter(|&cand| {
                (!addressing.is_zero_page() || cand.0 <= 0x00FF) && has_unsuppressed_label(cand)
            })
            .and_then(|cand| {
                resolve_cand_loc(cand).map(|loc| SymbolicOffset {
                    base: SymbolicOffsetBase::Location(loc),
                    offset: 1,
                    radix: OffsetRadix::Decimal,
                })
            });

        let chosen = if site_loc.is_some() && !is_code_memory_site {
            plus1_candidate
                .or(prev_user_sys_candidate)
                .or(prev_adj_auto_candidate)
        } else if prev_user_sys_candidate.is_some_and(|sym| sym.offset == 1) {
            prev_user_sys_candidate
        } else if plus1_candidate.is_some_and(|sym| {
            matches!(sym.base, SymbolicOffsetBase::PreLabel(_))
                || sym
                    .base_addr(&self.address_map)
                    .is_some_and(has_user_or_system_label)
                || prev_user_sys_candidate.is_none()
        }) {
            plus1_candidate
        } else {
            prev_user_sys_candidate
                .or(plus1_candidate)
                .or(prev_adj_auto_candidate)
        };

        if let Some(sym) = chosen {
            let default_is_global = site_loc.is_none() || (is_code_memory_site && sym.offset > 0);
            let expression = self.format_symbolic_offset_at(sym, site_loc, addressing);
            SymbolicOffsetSuggestion {
                expression,
                default_is_global,
            }
        } else {
            SymbolicOffsetSuggestion {
                expression: String::new(),
                default_is_global: site_loc.is_none() || is_code_memory_site,
            }
        }
    }

    /// Runs analysis (when `auto_analyze` is `true`) or disassembly and pushes one undoable batch.
    pub(super) fn finalize_symbolic_mutation_batch(&mut self, mut commands: Vec<Command>) {
        if commands.is_empty() {
            return;
        }
        if self.settings.auto_analyze {
            let outcome = self.perform_analysis();
            commands.push(outcome.command);
        } else {
            let mut bases = BTreeSet::new();
            for cmd in &commands {
                match cmd {
                    Command::SetOperandOffset {
                        new_offset: Some(sym),
                        ..
                    }
                    | Command::SetAddressOffset {
                        new_offset: Some(sym),
                        ..
                    } => {
                        if let SymbolicOffsetBase::Location(loc) = sym.base {
                            bases.insert(loc);
                        }
                    }
                    _ => {}
                }
            }
            for base_loc in bases {
                let is_base_space = match base_loc {
                    Location::Offset(off) => self.address_map.region_at_offset(off).is_none(),
                    Location::External { space, .. } => space == ExternalSpace::Base,
                    Location::PreLabel(_) => false,
                };
                if is_base_space
                    && let Some(base_addr) = self.location_to_addr(base_loc)
                    && self.labels.get(&base_loc).is_none_or(Vec::is_empty)
                    && !self.excluded_addresses.contains(&base_addr)
                    && !self.user_excluded_addresses.contains(&base_loc)
                    && let Some(sys_vec) = self
                        .system_labels
                        .get(&base_addr)
                        .filter(|v| !v.is_empty())
                        .cloned()
                {
                    let old_label = self.labels.get(&base_loc).cloned();
                    let label_cmd = Command::SetLabel {
                        location: base_loc,
                        new_label: Some(sys_vec),
                        old_label,
                    };
                    label_cmd.apply(self);
                    commands.push(label_cmd);
                }
            }
            self.disassemble();
        }
        if commands.len() == 1
            && let Some(single) = commands.pop()
        {
            self.push_command(single);
        } else {
            self.push_command(Command::Batch(commands));
        }
    }

    /// Applies Tier 1 `operand_offset` updates at explicit [`Location`]s and appends undo commands.
    fn append_operand_offset_commands_at(
        &mut self,
        updates: &[SymbolicOffsetUpdate],
        commands: &mut Vec<Command>,
    ) {
        for &SymbolicOffsetUpdate {
            location: loc,
            offset: raw_new_offset,
        } in updates
        {
            let new_offset = raw_new_offset.filter(|sym| sym.offset != 0);
            let old_offset = self.annotations.get(loc).and_then(|e| e.operand_offset);
            let cmd = Command::SetOperandOffset {
                location: loc,
                new_offset,
                old_offset,
            };
            cmd.apply(self);
            commands.push(cmd);
        }
    }

    /// Applies Tier 2 `address_offset` updates at explicit [`Location`]s and appends undo commands.
    fn append_address_offset_commands_at(
        &mut self,
        updates: &[SymbolicOffsetUpdate],
        site_locs: &[Location],
        commands: &mut Vec<Command>,
    ) {
        let mut cleared_sites = BTreeSet::new();
        let mut candidate_set = BTreeSet::new();
        for &site in site_locs {
            candidate_set.insert(site);
            if let Some(pc) = site.offset()
                && let Some(pair) = self.split_table_pair_at_offset(pc)
            {
                candidate_set.insert(Location::Offset(pair.first_off));
                candidate_set.insert(Location::Offset(pair.second_off));
            }
        }
        let candidate_sites: Vec<Location> = candidate_set.into_iter().collect();

        for &SymbolicOffsetUpdate {
            location: target_loc,
            offset: raw_new_offset,
        } in updates
        {
            let target_addr_opt = self.location_to_addr(target_loc);
            let new_offset = raw_new_offset.filter(|sym| sym.offset != 0);

            if new_offset.is_some() {
                if let Some(old_vec) = self.labels.get(&target_loc).cloned()
                    && old_vec.iter().any(|l| l.kind == LabelKind::User)
                {
                    let retained_system: Vec<Label> = old_vec
                        .iter()
                        .filter(|l| l.kind == LabelKind::System)
                        .cloned()
                        .collect();
                    let clear_label_cmd = Command::SetLabel {
                        location: target_loc,
                        new_label: (!retained_system.is_empty()).then_some(retained_system),
                        old_label: Some(old_vec),
                    };
                    clear_label_cmd.apply(self);
                    commands.push(clear_label_cmd);
                }

                if let Some(target_addr) = target_addr_opt {
                    for &cand_loc in &candidate_sites {
                        if let Some(old_op_offset) = self
                            .annotations
                            .get(cand_loc)
                            .and_then(|e| e.operand_offset)
                            .filter(|sym| sym.matches_target(target_addr, &self.address_map))
                            && cleared_sites.insert(cand_loc)
                        {
                            let clear_tier1_cmd = Command::SetOperandOffset {
                                location: cand_loc,
                                new_offset: None,
                                old_offset: Some(old_op_offset),
                            };
                            clear_tier1_cmd.apply(self);
                            commands.push(clear_tier1_cmd);
                        }
                    }
                }
            }

            let old_offset = self
                .annotations
                .get(target_loc)
                .and_then(|e| e.address_offset);
            let set_addr_cmd = Command::SetAddressOffset {
                location: target_loc,
                new_offset,
                old_offset,
            };
            set_addr_cmd.apply(self);
            commands.push(set_addr_cmd);
        }
    }

    /// Applies Tier 1 per-site `operand_offset` updates at `Location`s, runs analysis when
    /// `auto_analyze` is enabled, and records one undoable batch.
    pub fn apply_operand_offsets_at(&mut self, updates: &[SymbolicOffsetUpdate]) {
        if updates.is_empty() {
            return;
        }
        let mut commands = Vec::with_capacity(updates.len() + 1);
        self.append_operand_offset_commands_at(updates, &mut commands);
        self.finalize_symbolic_mutation_batch(commands);
    }

    /// Applies Tier 1 per-site `operand_offset` updates, runs analysis when `auto_analyze` is enabled, and records one undoable batch.
    pub fn apply_operand_offsets(&mut self, updates: &[(Addr, Option<SymbolicOffset>)]) {
        let loc_updates: Vec<SymbolicOffsetUpdate> = updates
            .iter()
            .map(|&(addr, offset)| SymbolicOffsetUpdate {
                location: self.addr_to_location_fallback(addr),
                offset,
            })
            .collect();
        self.apply_operand_offsets_at(&loc_updates);
    }

    /// Applies Tier 2 global `address_offset` updates at `Location`s and clears shadowing Tier 1
    /// offsets across `site_locs`.
    pub fn apply_address_offsets_for_sites_at(
        &mut self,
        updates: &[SymbolicOffsetUpdate],
        site_locs: &[Location],
    ) {
        if updates.is_empty() {
            return;
        }
        let mut commands = Vec::with_capacity(updates.len() * 2 + site_locs.len() + 1);
        self.append_address_offset_commands_at(updates, site_locs, &mut commands);
        self.finalize_symbolic_mutation_batch(commands);
    }

    /// Applies Tier 2 global `address_offset` updates and clears shadowing Tier 1 offsets across `site_addrs`.
    pub fn apply_address_offsets_for_sites(
        &mut self,
        updates: &[(Addr, Option<SymbolicOffset>)],
        site_addrs: &[Addr],
    ) {
        let loc_updates: Vec<SymbolicOffsetUpdate> = updates
            .iter()
            .map(|&(addr, offset)| SymbolicOffsetUpdate {
                location: self.addr_to_location_fallback(addr),
                offset,
            })
            .collect();
        let loc_sites: Vec<Location> = site_addrs
            .iter()
            .map(|&addr| self.addr_to_location_fallback(addr))
            .collect();
        self.apply_address_offsets_for_sites_at(&loc_updates, &loc_sites);
    }

    /// Applies Tier 2 global `address_offset` updates and clears conflicting user labels and shadowing Tier 1 offsets at `site_addr`.
    pub fn apply_address_offsets(
        &mut self,
        updates: &[(Addr, Option<SymbolicOffset>)],
        site_addr: Option<Addr>,
    ) {
        self.apply_address_offsets_for_sites(updates, site_addr.as_slice());
    }

    /// Applies mixed Tier 1 `operand_offset` and Tier 2 `address_offset` updates at `Location`s
    /// in one undoable batch.
    pub fn apply_combined_symbolic_offsets_at(
        &mut self,
        operand_updates: &[SymbolicOffsetUpdate],
        address_updates: &[SymbolicOffsetUpdate],
        site_locs: &[Location],
    ) {
        if operand_updates.is_empty() && address_updates.is_empty() {
            return;
        }
        let mut commands =
            Vec::with_capacity(operand_updates.len() + address_updates.len() * 2 + 2);
        self.append_operand_offset_commands_at(operand_updates, &mut commands);
        self.append_address_offset_commands_at(address_updates, site_locs, &mut commands);
        self.finalize_symbolic_mutation_batch(commands);
    }

    /// Checks and plans a user label or Tier 2 symbolic offset submission at `target_loc`
    /// without mutating state.
    fn plan_user_label_or_address_offset_at(
        &self,
        target_loc: Location,
        address: Addr,
        name: &str,
        locality: LabelLocality,
        site_loc: Option<Location>,
    ) -> Result<LabelOrAddressOffsetPlan, String> {
        let trimmed = name.trim();
        if trimmed.contains(['+', '-']) {
            let scope = site_loc
                .and_then(Location::offset)
                .and_then(|off| self.enclosing_scope_for_offset(off))
                .or_else(|| {
                    target_loc
                        .offset()
                        .and_then(|off| self.enclosing_scope_for_offset(off))
                });
            let parsed = self.parse_symbolic_offset_input_at(
                site_loc,
                trimmed,
                address,
                OffsetAddressing::for_address(address),
                scope,
            )?;
            return Ok(LabelOrAddressOffsetPlan::AddressOffset(parsed));
        }

        let _ = self.normalize_and_validate_plain_user_label_at(target_loc, trimmed, locality)?;
        Ok(LabelOrAddressOffsetPlan::PlainLabel)
    }

    /// Checks a `LabelDialog` (`l`) or `r2000_set_label_name` submission at `target_loc` without
    /// mutating [`AppState`].
    ///
    /// # Errors
    ///
    /// Returns a diagnostic message if `name` is an invalid identifier, collides with an existing
    /// label at another location or a region `pre_label`, or fails symbolic offset parsing.
    pub fn validate_user_label_or_address_offset_at(
        &self,
        target_loc: Location,
        address: Addr,
        name: &str,
        locality: LabelLocality,
        site_loc: Option<Location>,
    ) -> Result<(), String> {
        self.plan_user_label_or_address_offset_at(target_loc, address, name, locality, site_loc)
            .map(|_| ())
    }

    /// Checks a `LabelDialog` (`l`) or `r2000_set_label_name` submission without mutating [`AppState`].
    ///
    /// # Errors
    ///
    /// Returns a diagnostic message if `name` is an invalid identifier, collides with an existing
    /// label at another location or a region `pre_label`, or fails symbolic offset parsing.
    ///
    /// # Examples
    ///
    /// ```
    /// use regenerator2000_core::state::{
    ///     Addr, AppState, Label, LabelKind, LabelLocality, LabelType, Location,
    /// };
    ///
    /// let mut state = AppState::new();
    /// state.labels.insert(
    ///     Location::external_base(Addr(0x00FB)),
    ///     vec![Label {
    ///         name: "zp_ptr".to_string(),
    ///         kind: LabelKind::User,
    ///         label_type: LabelType::ZeroPagePointer,
    ///     }],
    /// );
    ///
    /// // Valid plain identifier and valid Tier 2 symbolic offset expression:
    /// assert!(state.validate_user_label_or_address_offset(Addr(0x00FC), "ptr_hi", LabelLocality::Global, None).is_ok());
    /// assert!(state.validate_user_label_or_address_offset(Addr(0x00FC), "zp_ptr + 1", LabelLocality::Global, None).is_ok());
    ///
    /// // Rejects corrupt plain-label syntax and duplicate label names:
    /// assert!(state.validate_user_label_or_address_offset(Addr(0x00FC), "(corrupt)", LabelLocality::Global, None).is_err());
    /// assert!(state.validate_user_label_or_address_offset(Addr(0x00FC), "zp_ptr", LabelLocality::Global, None).is_err());
    /// ```
    pub fn validate_user_label_or_address_offset(
        &self,
        address: Addr,
        name: &str,
        locality: LabelLocality,
        site_addr: Option<Addr>,
    ) -> Result<(), String> {
        let target_loc = self.addr_to_location_fallback(address);
        let site_loc = site_addr.map(|sa| self.addr_to_location_fallback(sa));
        self.validate_user_label_or_address_offset_at(target_loc, address, name, locality, site_loc)
    }

    /// Applies or clears a user label or Tier 2 `address_offset` at `target_loc` with mutual
    /// exclusion.
    ///
    /// # Errors
    ///
    /// Returns a diagnostic message without mutating state if `name` fails expression parsing,
    /// contains invalid plain-label characters, or duplicates an existing label name.
    pub fn apply_user_label_or_address_offset_at(
        &mut self,
        target_loc: Location,
        address: Addr,
        name: &str,
        locality: LabelLocality,
        site_loc: Option<Location>,
    ) -> Result<Option<SymbolicOffset>, String> {
        match self
            .plan_user_label_or_address_offset_at(target_loc, address, name, locality, site_loc)?
        {
            LabelOrAddressOffsetPlan::AddressOffset(parsed) => {
                self.apply_address_offsets_for_sites_at(
                    &[SymbolicOffsetUpdate {
                        location: target_loc,
                        offset: parsed,
                    }],
                    site_loc.as_slice(),
                );
                Ok(parsed)
            }
            LabelOrAddressOffsetPlan::PlainLabel => {
                let label_cmd =
                    self.create_set_user_label_command_at(target_loc, name, locality)?;
                let mut commands = Vec::with_capacity(3);
                label_cmd.apply(self);
                commands.push(label_cmd);

                if let Some(old_offset) = self
                    .annotations
                    .get(target_loc)
                    .and_then(|e| e.address_offset)
                {
                    let clear_offset_cmd = Command::SetAddressOffset {
                        location: target_loc,
                        new_offset: None,
                        old_offset: Some(old_offset),
                    };
                    clear_offset_cmd.apply(self);
                    commands.push(clear_offset_cmd);
                }

                self.finalize_symbolic_mutation_batch(commands);
                Ok(None)
            }
        }
    }

    /// Applies or clears a user label or Tier 2 `address_offset` at `address` with mutual exclusion.
    ///
    /// # Errors
    ///
    /// Returns a diagnostic message without mutating state if `name` fails expression parsing,
    /// contains invalid plain-label characters, or duplicates an existing label name.
    pub fn apply_user_label_or_address_offset(
        &mut self,
        address: Addr,
        name: &str,
        locality: LabelLocality,
        site_addr: Option<Addr>,
    ) -> Result<Option<SymbolicOffset>, String> {
        let target_loc = self.addr_to_location_fallback(address);
        let site_loc = site_addr.map(|sa| self.addr_to_location_fallback(sa));
        self.apply_user_label_or_address_offset_at(target_loc, address, name, locality, site_loc)
    }
}

/// Strips surrounding whitespace and any balanced outer `(...)` wrapper pairs from `input`.
#[must_use]
fn strip_balanced_parens(input: &str) -> &str {
    let mut s = input.trim();
    while let Some(inner) = s.strip_prefix('(').and_then(|rest| rest.strip_suffix(')')) {
        let mut depth = 0i32;
        let mut balanced = true;
        for ch in inner.chars() {
            match ch {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth < 0 {
                        balanced = false;
                        break;
                    }
                }
                _ => {}
            }
        }
        if balanced && depth == 0 {
            s = inner.trim();
        } else {
            break;
        }
    }
    s
}

/// Parses an unsigned displacement literal (`$hex`, `0xhex`, or decimal) and its [`OffsetRadix`].
fn parse_unsigned_offset_literal(raw: &str) -> Result<(u32, OffsetRadix), String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Missing displacement magnitude".to_string());
    }
    if let Some(hex) = trimmed.strip_prefix('$') {
        let val = u32::from_str_radix(hex, 16)
            .map_err(|_| format!("Invalid hexadecimal displacement '{trimmed}'"))?;
        return Ok((val, OffsetRadix::Hex));
    }
    if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        let val = u32::from_str_radix(hex, 16)
            .map_err(|_| format!("Invalid hexadecimal displacement '{trimmed}'"))?;
        return Ok((val, OffsetRadix::Hex));
    }
    if !trimmed.bytes().next().is_some_and(|b| b.is_ascii_digit()) {
        return Err(format!("Invalid displacement '{trimmed}'"));
    }
    let val: u32 = trimmed
        .parse()
        .map_err(|_| format!("Invalid decimal displacement '{trimmed}'"))?;
    Ok((val, OffsetRadix::Decimal))
}

#[cfg(test)]
mod tests {
    use super::super::address_map::{AddressMap, RegionKind};
    use super::super::types::{ExternalXRefs, XRef, XRefKind};
    use super::*;
    use crate::commands::UndoStack;

    #[test]
    fn test_mutual_exclusion_user_label_and_address_offset_multi_step_undo_redo() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        // $1000: STA $FB (85 FB), $1002: STA $FC (85 FC)
        state.raw_data = vec![0x85, 0xFB, 0x85, 0xFC];
        state.block_types = vec![BlockType::Code; 4];
        let loc_fb = Location::external_base(Addr(0x00FB));
        let loc_fc = Location::external_base(Addr(0x00FC));
        state.labels.insert(
            loc_fb,
            vec![Label {
                name: "zp_ptr".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::UserDefined,
            }],
        );
        // Establish baseline Step 0 before recording undoable transitions.
        state.perform_analysis();
        state.undo_stack = UndoStack::new();

        let operand_at_1002 = |s: &AppState| -> String {
            s.disassembly
                .iter()
                .find(|l| l.external_label_address.is_none() && l.address == Addr(0x1002))
                .expect("$1002 instruction must exist")
                .operand
                .clone()
        };
        let has_preamble_fc = |s: &AppState| -> bool {
            s.external_label_definitions(ExternalXRefs::Omit)
                .iter()
                .any(|l| l.external_label_address == Some(Addr(0x00FC)))
        };

        let assert_step_0 = |s: &AppState, label: &str| {
            let fc_labels = s.labels.get(&loc_fc).expect(label);
            assert_eq!(fc_labels[0].name, "zpa_FC", "{label}");
            assert_eq!(fc_labels[0].kind, LabelKind::Auto, "{label}");
            assert!(
                s.annotations
                    .get(loc_fc)
                    .and_then(|e| e.address_offset)
                    .is_none(),
                "{label}"
            );
            assert_eq!(
                s.cross_refs
                    .get(&loc_fb)
                    .expect("cross-references for $00FB should exist"),
                &vec![XRef::new_with_offset(Addr(0x1000), 0, XRefKind::Write)],
                "{label}"
            );
            assert_eq!(
                s.cross_refs
                    .get(&loc_fc)
                    .expect("cross-references for $00FC should exist"),
                &vec![XRef::new_with_offset(Addr(0x1002), 2, XRefKind::Write)],
                "{label}"
            );
            assert!(has_preamble_fc(s), "{label}");
            assert_eq!(operand_at_1002(s), "zpa_FC", "{label}");
        };

        let assert_step_1 = |s: &AppState, label: &str| {
            let fc_labels = s.labels.get(&loc_fc).expect(label);
            assert_eq!(fc_labels[0].name, "temp_fc", "{label}");
            assert_eq!(fc_labels[0].kind, LabelKind::User, "{label}");
            assert!(
                s.annotations
                    .get(loc_fc)
                    .and_then(|e| e.address_offset)
                    .is_none(),
                "{label}"
            );
            assert_eq!(
                s.cross_refs
                    .get(&loc_fc)
                    .expect("cross-references for $00FC should exist"),
                &vec![XRef::new_with_offset(Addr(0x1002), 2, XRefKind::Write)],
                "{label}"
            );
            assert!(has_preamble_fc(s), "{label}");
            assert_eq!(operand_at_1002(s), "temp_fc", "{label}");
        };

        let expected_sym = SymbolicOffset {
            base: SymbolicOffsetBase::Location(loc_fb),
            offset: 1,
            radix: OffsetRadix::Decimal,
        };
        let assert_step_2 = |s: &AppState, label: &str| {
            assert!(
                !s.labels.contains_key(&loc_fc),
                "{label}: user label must be cleared before perform_analysis"
            );
            assert_eq!(
                s.annotations.get(loc_fc).and_then(|e| e.address_offset),
                Some(expected_sym),
                "{label}"
            );
            assert_eq!(
                s.cross_refs
                    .get(&loc_fb)
                    .expect("cross-references for $00FB should exist"),
                &vec![
                    XRef::new_with_offset(Addr(0x1000), 0, XRefKind::Write),
                    XRef::new_with_offset(Addr(0x1002), 2, XRefKind::Write),
                ],
                "{label}"
            );
            assert!(!s.cross_refs.contains_key(&loc_fc), "{label}");
            assert!(!has_preamble_fc(s), "{label}");
            assert_eq!(operand_at_1002(s), "zp_ptr + 1", "{label}");
        };

        let assert_step_3 = |s: &AppState, label: &str| {
            let fc_labels = s.labels.get(&loc_fc).expect(label);
            assert_eq!(fc_labels[0].name, "ptr_hi", "{label}");
            assert_eq!(fc_labels[0].kind, LabelKind::User, "{label}");
            assert!(
                s.annotations
                    .get(loc_fc)
                    .and_then(|e| e.address_offset)
                    .is_none(),
                "{label}"
            );
            assert_eq!(
                s.cross_refs
                    .get(&loc_fb)
                    .expect("cross-references for $00FB should exist"),
                &vec![XRef::new_with_offset(Addr(0x1000), 0, XRefKind::Write)],
                "{label}"
            );
            assert_eq!(
                s.cross_refs
                    .get(&loc_fc)
                    .expect("cross-references for $00FC should exist"),
                &vec![XRef::new_with_offset(Addr(0x1002), 2, XRefKind::Write)],
                "{label}"
            );
            assert!(has_preamble_fc(s), "{label}");
            assert_eq!(operand_at_1002(s), "ptr_hi", "{label}");
        };

        // Checkpoint 0 (Baseline)
        assert_step_0(&state, "Checkpoint 0");

        // Step 1: Set User label "temp_fc" at $00FC
        state
            .apply_user_label_or_address_offset(
                Addr(0x00FC),
                "temp_fc",
                LabelLocality::Global,
                None,
            )
            .expect("label/offset operation should succeed");
        assert_step_1(&state, "Step 1");

        // Step 2: Apply Tier 2 address_offset ("zp_ptr + 1") at $00FC
        let applied_sym = state
            .apply_user_label_or_address_offset(
                Addr(0x00FC),
                "zp_ptr + 1",
                LabelLocality::Global,
                None,
            )
            .expect("label/offset operation should succeed");
        assert_eq!(applied_sym, Some(expected_sym));
        assert_step_2(&state, "Step 2");

        // Step 3: Apply plain User label "ptr_hi" at $00FC (clears Tier 2 address_offset)
        state
            .apply_user_label_or_address_offset(Addr(0x00FC), "ptr_hi", LabelLocality::Global, None)
            .expect("setting plain user label should succeed");
        assert_step_3(&state, "Step 3");

        // Step 4: Clear User label "" at $00FC (regenerates Auto zpa_FC, no ghost offset)
        state
            .apply_user_label_or_address_offset(Addr(0x00FC), "", LabelLocality::Global, None)
            .expect("clearing user label should succeed");
        assert_step_0(&state, "Step 4");

        // 4 consecutive Undo calls: 4 -> 3 -> 2 -> 1 -> 0
        state.undo_last_command();
        assert_step_3(&state, "Undo 4 -> 3");
        state.undo_last_command();
        assert_step_2(&state, "Undo 3 -> 2");
        state.undo_last_command();
        assert_step_1(&state, "Undo 2 -> 1");
        state.undo_last_command();
        assert_step_0(&state, "Undo 1 -> 0");

        // 4 consecutive Redo calls: 0 -> 1 -> 2 -> 3 -> 4
        state.redo_last_command();
        assert_step_1(&state, "Redo 0 -> 1");
        state.redo_last_command();
        assert_step_2(&state, "Redo 1 -> 2");
        state.redo_last_command();
        assert_step_3(&state, "Redo 2 -> 3");
        state.redo_last_command();
        assert_step_0(&state, "Redo 3 -> 4");
    }

    #[test]
    fn test_apply_global_address_offset_from_site_clears_shadowing_tier1_operand_offset() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        // $1000: STA $FB (85 FB), $1002: STA $FC (85 FC)
        state.raw_data = vec![0x85, 0xFB, 0x85, 0xFC];
        state.block_types = vec![BlockType::Code; 4];
        let loc_fa = Location::external_base(Addr(0x00FA));
        let loc_fb = Location::external_base(Addr(0x00FB));
        let loc_fc = Location::external_base(Addr(0x00FC));
        let loc_fd = Location::external_base(Addr(0x00FD));
        let loc_1000 = Location::Offset(0);
        let loc_1002 = Location::Offset(2);
        state.labels.insert(
            loc_fa,
            vec![Label {
                name: "alt_base".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::UserDefined,
            }],
        );
        state.labels.insert(
            loc_fb,
            vec![Label {
                name: "zp_ptr".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::UserDefined,
            }],
        );
        state.perform_analysis();
        state.undo_stack = UndoStack::new();

        let tier1_sym = SymbolicOffset {
            base: SymbolicOffsetBase::Location(loc_fa),
            offset: 2,
            radix: OffsetRadix::Decimal,
        };
        state.apply_operand_offsets(&[(Addr(0x1002), Some(tier1_sym))]);
        let op_1002 = state
            .disassembly
            .iter()
            .find(|l| l.address == Addr(0x1002))
            .expect("disassembly line at $1002 should exist");
        assert_eq!(op_1002.operand, "alt_base + 2");

        // Apply Tier 2 address_offset on $00FC from site_addr = Some($1002)
        let tier2_sym = SymbolicOffset {
            base: SymbolicOffsetBase::Location(loc_fb),
            offset: 1,
            radix: OffsetRadix::Decimal,
        };
        state.apply_address_offsets(&[(Addr(0x00FC), Some(tier2_sym))], Some(Addr(0x1002)));

        assert!(
            state
                .annotations
                .get(loc_1002)
                .and_then(|e| e.operand_offset)
                .is_none(),
            "Shadowing Tier 1 operand_offset at $1002 must be cleared"
        );
        assert_eq!(
            state.annotations.get(loc_fc).and_then(|e| e.address_offset),
            Some(tier2_sym)
        );
        assert_eq!(
            state
                .disassembly
                .iter()
                .find(|l| l.address == Addr(0x1002))
                .expect("disassembly line at $1002 should exist")
                .operand,
            "zp_ptr + 1"
        );

        // Undo restores Tier 1 alt_base + 2 at $1002 and clears Tier 2 at $00FC
        state.undo_last_command();
        assert_eq!(
            state
                .annotations
                .get(loc_1002)
                .and_then(|e| e.operand_offset),
            Some(tier1_sym)
        );
        assert!(
            state
                .annotations
                .get(loc_fc)
                .and_then(|e| e.address_offset)
                .is_none()
        );
        assert_eq!(
            state
                .disassembly
                .iter()
                .find(|l| l.address == Addr(0x1002))
                .expect("disassembly line at $1002 should exist")
                .operand,
            "alt_base + 2"
        );

        // Redo re-applies Tier 2 zp_ptr + 1 and clears shadowing Tier 1
        state.redo_last_command();
        assert!(
            state
                .annotations
                .get(loc_1002)
                .and_then(|e| e.operand_offset)
                .is_none()
        );
        assert_eq!(
            state
                .disassembly
                .iter()
                .find(|l| l.address == Addr(0x1002))
                .expect("disassembly line at $1002 should exist")
                .operand,
            "zp_ptr + 1"
        );

        // Unrelated Tier 1 `operand_offset` on $1000 (`STA $FB` -> alt_base + 1) must NOT be
        // clobbered when setting a Tier 2 `address_offset` on a different target ($00FD) with
        // `site_addr = Some($1000)`!
        let unrelated_tier1 = SymbolicOffset {
            base: SymbolicOffsetBase::Location(loc_fa),
            offset: 1,
            radix: OffsetRadix::Decimal,
        };
        state.apply_operand_offsets(&[(Addr(0x1000), Some(unrelated_tier1))]);
        let fd_tier2 = SymbolicOffset {
            base: SymbolicOffsetBase::Location(loc_fb),
            offset: 2,
            radix: OffsetRadix::Decimal,
        };
        state.apply_address_offsets(&[(Addr(0x00FD), Some(fd_tier2))], Some(Addr(0x1000)));
        assert_eq!(
            state
                .annotations
                .get(loc_1000)
                .and_then(|e| e.operand_offset),
            Some(unrelated_tier1),
            "Unrelated Tier 1 operand_offset targeting $00FB must be preserved when setting Tier 2 on $00FD"
        );

        // Multi-update slice where the SECOND target ($00FB) matches $1000's Tier 1 offset still clears it
        let fe_tier2 = SymbolicOffset {
            base: SymbolicOffsetBase::Location(loc_fb),
            offset: 3,
            radix: OffsetRadix::Decimal,
        };
        let fb_tier2 = SymbolicOffset {
            base: SymbolicOffsetBase::Location(loc_fa),
            offset: 1,
            radix: OffsetRadix::Hex,
        };
        state.apply_address_offsets(
            &[
                (Addr(0x00FE), Some(fe_tier2)),
                (Addr(0x00FB), Some(fb_tier2)),
            ],
            Some(Addr(0x1000)),
        );
        assert!(
            state
                .annotations
                .get(loc_1000)
                .and_then(|e| e.operand_offset)
                .is_none(),
            "Multi-update batch must still clear Tier 1 on $1000 when a later target_addr ($00FB) matches"
        );
        let _ = loc_fd;
    }

    #[test]
    fn test_apply_immediate_format_clears_stale_operand_offset_and_preserves_matching() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        // $1000: LDA #$FF (A9 FF)
        state.raw_data = vec![0xA9, 0xFF];
        state.block_types = vec![BlockType::Code; 2];
        let loc_c100 = Location::external_base(Addr(0xC100));
        let loc_1000 = Location::Offset(0);
        state.labels.insert(
            loc_c100,
            vec![Label {
                name: "sub_C100".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::Subroutine,
            }],
        );
        state.perform_analysis();
        state.undo_stack = UndoStack::new();

        let sym = SymbolicOffset {
            base: SymbolicOffsetBase::Location(loc_c100),
            offset: -1,
            radix: OffsetRadix::Decimal,
        };
        state.apply_immediate_format_with_offset(
            Addr(0x1000),
            Some(ImmediateFormat::LowByte(Addr(0xC0FF))),
            Some(sym),
        );
        assert_eq!(state.disassembly[0].operand, "#<(sub_C100 - 1)");

        // Matching target ($C0FF) keeps operand_offset intact
        state.apply_immediate_format(Addr(0x1000), Some(ImmediateFormat::LowByte(Addr(0xC0FF))));
        assert_eq!(
            state
                .annotations
                .get(loc_1000)
                .and_then(|e| e.operand_offset),
            Some(sym)
        );

        // Switching to Hex clears stale operand_offset in the same undoable batch
        state.apply_immediate_format(Addr(0x1000), Some(ImmediateFormat::Hex));
        assert!(
            state
                .annotations
                .get(loc_1000)
                .and_then(|e| e.operand_offset)
                .is_none()
        );
        assert_eq!(state.disassembly[0].operand, "#$ff");

        // Single undo restores both LowByte($C0FF) and operand_offset
        state.undo_last_command();
        assert_eq!(
            state
                .annotations
                .get(loc_1000)
                .and_then(|e| e.operand_offset),
            Some(sym)
        );
        assert_eq!(state.disassembly[0].operand, "#<(sub_C100 - 1)");

        // Switching to LowByte of a DIFFERENT target ($D0FF) also clears stale operand_offset
        state.apply_immediate_format(Addr(0x1000), Some(ImmediateFormat::LowByte(Addr(0xD0FF))));
        assert!(
            state
                .annotations
                .get(loc_1000)
                .and_then(|e| e.operand_offset)
                .is_none()
        );
    }

    #[test]
    fn test_parse_symbolic_offset_input_valid_forms_and_radices() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        state.raw_data = vec![0xEA; 0x30];
        state.block_types = vec![BlockType::Code; 0x30];

        for (addr, name, ltype) in [
            (0x00FB, "zp_ptr", LabelType::UserDefined),
            (0x0400, "SCREEN_RAM", LabelType::UserDefined),
            (0xC100, "sub_C100", LabelType::Subroutine),
            (0x0100, "stack_tab", LabelType::UserDefined),
            (0x1000, "irq", LabelType::Subroutine),
            (0x00FD, "loop_var", LabelType::LocalUserDefined),
            (0x1010, "scoped_local", LabelType::LocalUserDefined),
        ] {
            let loc = state.addr_to_location_fallback(Addr(addr));
            state.labels.insert(
                loc,
                vec![Label {
                    name: name.to_string(),
                    kind: LabelKind::User,
                    label_type: ltype,
                }],
            );
        }
        state
            .annotations
            .update(Location::Offset(0), |e| e.scope = Some(0x20));

        let ext_base = |a: u16| SymbolicOffsetBase::Location(Location::external_base(Addr(a)));

        // 1. Decimal positive
        assert_eq!(
            state
                .parse_symbolic_offset_input(
                    "zp_ptr + 1",
                    Addr(0x00FC),
                    OffsetAddressing::ZeroPage,
                    None
                )
                .expect("valid zero-page symbolic offset should parse"),
            Some(SymbolicOffset {
                base: ext_base(0x00FB),
                offset: 1,
                radix: OffsetRadix::Decimal,
            })
        );

        // 2. Hex `$` negative
        assert_eq!(
            state
                .parse_symbolic_offset_input(
                    "sub_C100 - $10",
                    Addr(0xC0F0),
                    OffsetAddressing::Absolute,
                    None
                )
                .expect("valid absolute symbolic offset should parse"),
            Some(SymbolicOffset {
                base: ext_base(0xC100),
                offset: -16,
                radix: OffsetRadix::Hex,
            })
        );

        // 3. Hex `0x` positive
        assert_eq!(
            state
                .parse_symbolic_offset_input(
                    "SCREEN_RAM + 0x28",
                    Addr(0x0428),
                    OffsetAddressing::Absolute,
                    None
                )
                .expect("valid absolute symbolic offset should parse"),
            Some(SymbolicOffset {
                base: ext_base(0x0400),
                offset: 40,
                radix: OffsetRadix::Hex,
            })
        );

        // 4. Bare symbol auto-displacement & zero-offset clear
        assert_eq!(
            state
                .parse_symbolic_offset_input(
                    "SCREEN_RAM",
                    Addr(0x0428),
                    OffsetAddressing::Absolute,
                    None
                )
                .expect("valid absolute symbolic offset should parse"),
            Some(SymbolicOffset {
                base: ext_base(0x0400),
                offset: 40,
                radix: OffsetRadix::Decimal,
            })
        );
        assert_eq!(
            state
                .parse_symbolic_offset_input(
                    "sub_C100",
                    Addr(0xC0FF),
                    OffsetAddressing::Absolute,
                    None
                )
                .expect("valid absolute symbolic offset should parse"),
            Some(SymbolicOffset {
                base: ext_base(0xC100),
                offset: -1,
                radix: OffsetRadix::Decimal,
            })
        );
        assert_eq!(
            state
                .parse_symbolic_offset_input(
                    "zp_ptr",
                    Addr(0x00FB),
                    OffsetAddressing::ZeroPage,
                    None
                )
                .expect("valid zero-page symbolic offset should parse"),
            None
        );

        // 5. Hex/numeric base & outer parentheses
        assert_eq!(
            state
                .parse_symbolic_offset_input(
                    "$C100 - 1",
                    Addr(0xC0FF),
                    OffsetAddressing::Absolute,
                    None
                )
                .expect("valid absolute symbolic offset should parse"),
            Some(SymbolicOffset {
                base: ext_base(0xC100),
                offset: -1,
                radix: OffsetRadix::Decimal,
            })
        );
        assert_eq!(
            state
                .parse_symbolic_offset_input(
                    "  (0xC100 - 1)  ",
                    Addr(0xC0FF),
                    OffsetAddressing::Absolute,
                    None
                )
                .expect("valid absolute symbolic offset should parse"),
            Some(SymbolicOffset {
                base: ext_base(0xC100),
                offset: -1,
                radix: OffsetRadix::Decimal,
            })
        );
        assert_eq!(
            state
                .parse_symbolic_offset_input(
                    "$0400",
                    Addr(0x0428),
                    OffsetAddressing::Absolute,
                    None
                )
                .expect("valid absolute symbolic offset should parse"),
            Some(SymbolicOffset {
                base: ext_base(0x0400),
                offset: 40,
                radix: OffsetRadix::Decimal,
            })
        );

        // 6. Signed displacement shorthand
        assert_eq!(
            state
                .parse_symbolic_offset_input("+1", Addr(0x00FC), OffsetAddressing::ZeroPage, None)
                .expect("valid zero-page symbolic offset should parse"),
            Some(SymbolicOffset {
                base: ext_base(0x00FB),
                offset: 1,
                radix: OffsetRadix::Decimal,
            })
        );
        assert_eq!(
            state
                .parse_symbolic_offset_input(
                    "- $10",
                    Addr(0xC0F0),
                    OffsetAddressing::Absolute,
                    None
                )
                .expect("valid absolute symbolic offset should parse"),
            Some(SymbolicOffset {
                base: ext_base(0xC100),
                offset: -16,
                radix: OffsetRadix::Hex,
            })
        );

        // 7. Scoped & local labels (`_`, `.`, `@` inside scope, and `irq.` / `irq::` outside)
        let irq_scope = Some(AddrSpan {
            start: Addr(0x1000),
            end: Addr(0x1020),
        });
        assert_eq!(state.enclosing_scope_for_address(Addr(0x1010)), irq_scope);
        for local_expr in ["_loop_var + 1", ".loop_var + 1", "@loop_var + 1"] {
            assert_eq!(
                state
                    .parse_symbolic_offset_input(
                        local_expr,
                        Addr(0x00FE),
                        OffsetAddressing::ZeroPage,
                        irq_scope
                    )
                    .expect("scoped zero-page symbolic offset should parse"),
                Some(SymbolicOffset {
                    base: ext_base(0x00FD),
                    offset: 1,
                    radix: OffsetRadix::Decimal,
                }),
                "failed on {local_expr}"
            );
        }
        for scoped_expr in ["irq.scoped_local + 1", "irq::scoped_local + 1"] {
            assert_eq!(
                state
                    .parse_symbolic_offset_input(
                        scoped_expr,
                        Addr(0x1011),
                        OffsetAddressing::Absolute,
                        None
                    )
                    .expect("valid absolute symbolic offset should parse"),
                Some(SymbolicOffset {
                    base: SymbolicOffsetBase::Location(Location::Offset(0x10)),
                    offset: 1,
                    radix: OffsetRadix::Decimal,
                }),
                "failed on {scoped_expr}"
            );
        }
        // Unscoped local outside `irq` must not leak into explicit `irq.loop_var` lookups.
        assert!(
            state
                .parse_symbolic_offset_input(
                    "irq.loop_var + 1",
                    Addr(0x00FE),
                    OffsetAddressing::ZeroPage,
                    None
                )
                .is_err()
        );

        // 8. Clear tokens
        for clear_tok in ["", "   ", "0", "+0", "-0", "$0", "0x0"] {
            assert_eq!(
                state
                    .parse_symbolic_offset_input(
                        clear_tok,
                        Addr(0x00FC),
                        OffsetAddressing::ZeroPage,
                        None
                    )
                    .expect("clear token should return Ok(None)"),
                None,
                "clear token '{clear_tok}' should return Ok(None)"
            );
        }
    }

    #[test]
    fn test_parse_symbolic_offset_input_errors_bounds_and_zp_mode_enforcement() {
        let mut state = AppState::new();
        for (addr, name) in [(0x00FB, "zp_ptr"), (0x0100, "stack_tab")] {
            state.labels.insert(
                Location::external_base(Addr(addr)),
                vec![Label {
                    name: name.to_string(),
                    kind: LabelKind::User,
                    label_type: LabelType::UserDefined,
                }],
            );
        }

        // 1. Target mismatch with actionable suggestion
        let mismatch_err = state
            .parse_symbolic_offset_input(
                "zp_ptr + 2",
                Addr(0x00FC),
                OffsetAddressing::ZeroPage,
                None,
            )
            .expect_err("invalid symbolic offset should be rejected");
        assert!(mismatch_err.contains("$00FD"), "got: {mismatch_err}");
        assert!(mismatch_err.contains("$00FC"), "got: {mismatch_err}");
        assert!(mismatch_err.contains("zp_ptr + 1"), "got: {mismatch_err}");

        // 2. Unknown base symbol
        assert!(
            state
                .parse_symbolic_offset_input(
                    "missing_sym + 1",
                    Addr(0x00FC),
                    OffsetAddressing::Absolute,
                    None
                )
                .is_err()
        );

        // 3. Non-wrapping 16-bit bounds (`base = effective_addr - offset`)
        assert!(
            state
                .parse_symbolic_offset_input(
                    "$0000 - 1",
                    Addr(0xFFFF),
                    OffsetAddressing::Absolute,
                    None
                )
                .is_err()
        );
        assert!(
            state
                .parse_symbolic_offset_input(
                    "$FFFF + 1",
                    Addr(0x0000),
                    OffsetAddressing::Absolute,
                    None
                )
                .is_err()
        );
        assert!(
            state
                .parse_symbolic_offset_input("+1", Addr(0x0000), OffsetAddressing::Absolute, None)
                .is_err(),
            "+1 at $0000 implies base = -1 (underflow)"
        );
        assert!(
            state
                .parse_symbolic_offset_input("-1", Addr(0xFFFF), OffsetAddressing::Absolute, None)
                .is_err(),
            "-1 at $FFFF implies base = $10000 (overflow)"
        );
        // Exact boundary hits remain valid
        assert_eq!(
            state
                .parse_symbolic_offset_input("-1", Addr(0x0000), OffsetAddressing::Absolute, None)
                .expect("valid absolute symbolic offset should parse"),
            Some(SymbolicOffset {
                base: SymbolicOffsetBase::Location(Location::external_base(Addr(0x0001))),
                offset: -1,
                radix: OffsetRadix::Decimal,
            })
        );
        assert_eq!(
            state
                .parse_symbolic_offset_input("+1", Addr(0xFFFF), OffsetAddressing::Absolute, None)
                .expect("valid absolute symbolic offset should parse"),
            Some(SymbolicOffset {
                base: SymbolicOffsetBase::Location(Location::external_base(Addr(0xFFFE))),
                offset: 1,
                radix: OffsetRadix::Decimal,
            })
        );

        // 4. `i16` overflow (`diff = +65535`)
        assert!(
            state
                .parse_symbolic_offset_input(
                    "$0000",
                    Addr(0xFFFF),
                    OffsetAddressing::Absolute,
                    None
                )
                .is_err()
        );

        // 5. ZP vs Forced-Absolute Rule (`stack_tab` = $0100 at effective $00FF)
        let zp_err = state
            .parse_symbolic_offset_input(
                "stack_tab - 1",
                Addr(0x00FF),
                OffsetAddressing::ZeroPage,
                None,
            )
            .expect_err("invalid symbolic offset should be rejected");
        assert!(zp_err.contains("<= $00FF"), "got: {zp_err}");

        assert_eq!(
            state
                .parse_symbolic_offset_input(
                    "stack_tab - 1",
                    Addr(0x00FF),
                    OffsetAddressing::Absolute,
                    None
                )
                .expect("valid absolute symbolic offset should parse"),
            Some(SymbolicOffset {
                base: SymbolicOffsetBase::Location(Location::external_base(Addr(0x0100))),
                offset: -1,
                radix: OffsetRadix::Decimal,
            })
        );

        // 6. Multi-byte UTF-8 inputs must return Err cleanly without char-boundary slicing panics
        for utf8_input in ["ä + 1", "ä", "ä.member + 1", "🚀 - 1", "🚀.x"] {
            assert!(
                state
                    .parse_symbolic_offset_input(
                        utf8_input,
                        Addr(0x00FC),
                        OffsetAddressing::Absolute,
                        None
                    )
                    .is_err(),
                "Multi-byte UTF-8 input '{utf8_input}' must return Err cleanly"
            );
        }
        assert!(
            state
                .apply_user_label_or_address_offset(
                    Addr(0x00FC),
                    "ä + 1",
                    LabelLocality::Global,
                    None,
                )
                .is_err()
        );

        // 7. Cross-scope `LocalUserDefined` isolation (`irq_a` at $1000..=$1020 vs `irq_b` at $2000..=$2020)
        state.set_origin(Addr(0x1000));
        state.raw_data = vec![0xEA; 0x1030];
        state.block_types = vec![BlockType::Code; 0x1030];
        for (addr, name, ltype) in [
            (0x1000, "irq_a", LabelType::Subroutine),
            (0x1010, "inner_local", LabelType::LocalUserDefined),
            (0x2000, "irq_b", LabelType::Subroutine),
        ] {
            let loc = state.addr_to_location_fallback(Addr(addr));
            state.labels.insert(
                loc,
                vec![Label {
                    name: name.to_string(),
                    kind: LabelKind::User,
                    label_type: ltype,
                }],
            );
        }
        state
            .annotations
            .update(Location::Offset(0x0000), |e| e.scope = Some(0x0020));
        state
            .annotations
            .update(Location::Offset(0x1000), |e| e.scope = Some(0x1020));

        // Valid inside owning scope `irq_a` and via `irq_a.inner_local`
        assert_eq!(
            state
                .parse_symbolic_offset_input(
                    "_inner_local + 1",
                    Addr(0x1011),
                    OffsetAddressing::Absolute,
                    Some(AddrSpan {
                        start: Addr(0x1000),
                        end: Addr(0x1020),
                    }),
                )
                .expect("scoped symbolic offset should parse"),
            Some(SymbolicOffset {
                base: SymbolicOffsetBase::Location(Location::Offset(0x0010)),
                offset: 1,
                radix: OffsetRadix::Decimal,
            })
        );
        assert_eq!(
            state
                .parse_symbolic_offset_input(
                    "irq_a.inner_local + 1",
                    Addr(0x1011),
                    OffsetAddressing::Absolute,
                    None
                )
                .expect("valid absolute symbolic offset should parse"),
            Some(SymbolicOffset {
                base: SymbolicOffsetBase::Location(Location::Offset(0x0010)),
                offset: 1,
                radix: OffsetRadix::Decimal,
            })
        );

        // Must NOT leak into sibling scope `irq_b` or unscoped global lookup
        assert!(
            state
                .parse_symbolic_offset_input(
                    "irq_b.inner_local + 1",
                    Addr(0x1011),
                    OffsetAddressing::Absolute,
                    None
                )
                .is_err(),
            "irq_a's inner_local must not leak through irq_b.inner_local"
        );
        assert!(
            state
                .parse_symbolic_offset_input(
                    "_inner_local + 1",
                    Addr(0x1011),
                    OffsetAddressing::Absolute,
                    Some(AddrSpan {
                        start: Addr(0x2000),
                        end: Addr(0x2020),
                    }),
                )
                .is_err(),
            "irq_a's inner_local must not leak when current_scope is irq_b"
        );
        assert!(
            state
                .parse_symbolic_offset_input(
                    "_inner_local + 1",
                    Addr(0x1011),
                    OffsetAddressing::Absolute,
                    None
                )
                .is_err(),
            "Scoped inner_local must not leak into unscoped lookup"
        );
    }

    #[test]
    fn test_effective_target_at_address_and_in_range_code_modes_and_relative_exclusion() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        // $1000: A5 FB       LDA $FB          (ZeroPage -> is_zp = true)
        // $1002: B1 FB       LDA ($FB),Y      (IndirectY -> is_zp = true)
        // $1004: BD FF 1F    LDA $1FFF,X      (AbsoluteX -> is_zp = false)
        // $1007: 6C 00 C0    JMP ($C000)      (Indirect -> is_zp = false)
        // $100A: A9 42       LDA #$42         (plain Immediate -> excluded)
        // $100C: A9 FF       LDA #$FF         (LowByte($C0FF) -> is_zp = false)
        // $100E: CA          DEX              (Implied -> excluded)
        // $100F: 0A          ASL A            (Accumulator -> excluded)
        // $1010: D0 EE       BNE $1000        (Relative -> excluded per Landmine 9!)
        state.raw_data = vec![
            0xA5, 0xFB, // $1000
            0xB1, 0xFB, // $1002
            0xBD, 0xFF, 0x1F, // $1004
            0x6C, 0x00, 0xC0, // $1007
            0xA9, 0x42, // $100A
            0xA9, 0xFF, // $100C
            0xCA, // $100E
            0x0A, // $100F
            0xD0, 0xEE, // $1010
        ];
        state.block_types = vec![BlockType::Code; state.raw_data.len()];
        state.annotations.update(Location::Offset(0x000C), |e| {
            e.immediate_format = Some(ImmediateFormat::LowByte(Addr(0xC0FF)));
        });

        assert_eq!(
            state.effective_target_at_address(Addr(0x1000)),
            Some(EffectiveTarget {
                site_addr: Addr(0x1000),
                raw_target: Addr(0x00FB),
                addressing: OffsetAddressing::ZeroPage,
            })
        );
        assert_eq!(
            state.effective_target_at_address(Addr(0x1002)),
            Some(EffectiveTarget {
                site_addr: Addr(0x1002),
                raw_target: Addr(0x00FB),
                addressing: OffsetAddressing::ZeroPage,
            })
        );
        assert_eq!(
            state.effective_target_at_address(Addr(0x1004)),
            Some(EffectiveTarget {
                site_addr: Addr(0x1004),
                raw_target: Addr(0x1FFF),
                addressing: OffsetAddressing::Absolute,
            })
        );
        assert_eq!(
            state.effective_target_at_address(Addr(0x1007)),
            Some(EffectiveTarget {
                site_addr: Addr(0x1007),
                raw_target: Addr(0xC000),
                addressing: OffsetAddressing::Absolute,
            })
        );
        assert_eq!(state.effective_target_at_address(Addr(0x100A)), None);
        assert_eq!(
            state.effective_target_at_address(Addr(0x100C)),
            Some(EffectiveTarget {
                site_addr: Addr(0x100C),
                raw_target: Addr(0xC0FF),
                addressing: OffsetAddressing::Absolute,
            })
        );
        assert_eq!(state.effective_target_at_address(Addr(0x100E)), None);
        assert_eq!(state.effective_target_at_address(Addr(0x100F)), None);
        assert_eq!(state.effective_target_at_address(Addr(0x1010)), None);

        // Mid-instruction operand byte ($1005 inside LDA $1FFF,X) must NOT misdecode as an opcode
        assert_eq!(state.effective_target_at_address(Addr(0x1005)), None);

        let all = state.effective_targets_in_range(Addr(0x1000), Addr(0x1011));
        assert_eq!(
            all,
            vec![
                EffectiveTarget {
                    site_addr: Addr(0x1000),
                    raw_target: Addr(0x00FB),
                    addressing: OffsetAddressing::ZeroPage,
                },
                EffectiveTarget {
                    site_addr: Addr(0x1002),
                    raw_target: Addr(0x00FB),
                    addressing: OffsetAddressing::ZeroPage,
                },
                EffectiveTarget {
                    site_addr: Addr(0x1004),
                    raw_target: Addr(0x1FFF),
                    addressing: OffsetAddressing::Absolute,
                },
                EffectiveTarget {
                    site_addr: Addr(0x1007),
                    raw_target: Addr(0xC000),
                    addressing: OffsetAddressing::Absolute,
                },
                EffectiveTarget {
                    site_addr: Addr(0x100C),
                    raw_target: Addr(0xC0FF),
                    addressing: OffsetAddressing::Absolute,
                },
            ]
        );
    }

    #[test]
    fn test_effective_targets_in_range_address_and_split_tables_backward_scan_and_dedup() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x2000));
        // 1. $2000..=$2005: BlockType::Address (3 words: $C0FF, $C1FF, $C2FF)
        // 2. $2006..=$2009: LoHiAddress Sub-block 1 (2 pairs: $D0FF, $D1FF)
        // 3. $200A..=$200F: LoHiAddress Sub-block 2 (splitter at $200A, 3 pairs: $E0FF, $E1FF, $E2FF)
        // 4. $2010..=$2013: HiLoAddress (2 pairs: $F0FF, $F1FF)
        state.raw_data = vec![
            0xFF, 0xC0, 0xFF, 0xC1, 0xFF, 0xC2, // $2000..=$2005 Address
            0xFF, 0xFF, 0xD0, 0xD1, // $2006..=$2009 LoHi Sub-block 1
            0xFF, 0xFF, 0xFF, 0xE0, 0xE1, 0xE2, // $200A..=$200F LoHi Sub-block 2
            0xF0, 0xF1, 0xFF, 0xFF, // $2010..=$2013 HiLo
        ];
        let mut block_types = vec![BlockType::Address; 6];
        block_types.extend(vec![BlockType::LoHiAddress; 10]);
        block_types.extend(vec![BlockType::HiLoAddress; 4]);
        state.block_types = block_types;
        state.splitters.insert(Location::Offset(0x0A));

        // Add a midpoint label `table_hi` on the high-byte half ($200D) of Sub-block 2 to verify
        // standard 6502 `LDA table_hi,X` labels do not split `LoHiAddress` pairing.
        state.labels.insert(
            Location::Offset(0x0D),
            vec![Label {
                name: "table_hi".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::Field,
            }],
        );

        // 1. Interior word of multi-word BlockType::Address
        assert_eq!(
            state.effective_targets_in_range(Addr(0x2002), Addr(0x2002)),
            vec![EffectiveTarget {
                site_addr: Addr(0x2002),
                raw_target: Addr(0xC1FF),
                addressing: OffsetAddressing::Absolute,
            }]
        );

        // 2. Second-half backward scan on LoHiAddress Sub-block 2 (stopping at splitter $200A!)
        assert_eq!(
            state.effective_targets_in_range(Addr(0x200D), Addr(0x200F)),
            vec![
                EffectiveTarget {
                    site_addr: Addr(0x200A),
                    raw_target: Addr(0xE0FF),
                    addressing: OffsetAddressing::Absolute,
                },
                EffectiveTarget {
                    site_addr: Addr(0x200B),
                    raw_target: Addr(0xE1FF),
                    addressing: OffsetAddressing::Absolute,
                },
                EffectiveTarget {
                    site_addr: Addr(0x200C),
                    raw_target: Addr(0xE2FF),
                    addressing: OffsetAddressing::Absolute,
                },
            ]
        );
        assert_eq!(
            state.effective_target_at_address(Addr(0x200E)),
            Some(EffectiveTarget {
                site_addr: Addr(0x200B),
                raw_target: Addr(0xE1FF),
                addressing: OffsetAddressing::Absolute,
            })
        );

        // 3. Full-table deduplication across both halves ($200A..=$200F yields 3 pairs, NOT 6!)
        assert_eq!(
            state.effective_targets_in_range(Addr(0x200A), Addr(0x200F)),
            vec![
                EffectiveTarget {
                    site_addr: Addr(0x200A),
                    raw_target: Addr(0xE0FF),
                    addressing: OffsetAddressing::Absolute,
                },
                EffectiveTarget {
                    site_addr: Addr(0x200B),
                    raw_target: Addr(0xE1FF),
                    addressing: OffsetAddressing::Absolute,
                },
                EffectiveTarget {
                    site_addr: Addr(0x200C),
                    raw_target: Addr(0xE2FF),
                    addressing: OffsetAddressing::Absolute,
                },
            ]
        );

        // 4. HiLoAddress second-half backward scan ($2012..=$2013 -> canonical $2010..=$2011)
        assert_eq!(
            state.effective_targets_in_range(Addr(0x2012), Addr(0x2013)),
            vec![
                EffectiveTarget {
                    site_addr: Addr(0x2010),
                    raw_target: Addr(0xF0FF),
                    addressing: OffsetAddressing::Absolute,
                },
                EffectiveTarget {
                    site_addr: Addr(0x2011),
                    raw_target: Addr(0xF1FF),
                    addressing: OffsetAddressing::Absolute,
                },
            ]
        );
    }

    #[test]
    fn test_suggest_symbolic_offset_across_idioms_and_existing_tiers() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        // $1000: STA $FC (85 FC)
        // $1002: LDA $0428,X (BD 28 04)
        // $1005: LoHiAddress 1 pair ($C0FF -> FF C0)
        state.raw_data = vec![0x85, 0xFC, 0xBD, 0x28, 0x04, 0xFF, 0xC0];
        state.block_types = vec![
            BlockType::Code,
            BlockType::Code,
            BlockType::Code,
            BlockType::Code,
            BlockType::Code,
            BlockType::LoHiAddress,
            BlockType::LoHiAddress,
        ];
        state.insert_user_labels(&[
            (0x00FB, "zp_ptr"),
            (0x0400, "SCREEN_RAM"),
            (0xC100, "sub_C100"),
        ]);

        // 1. ZP pointer high byte on Code instruction -> global true
        assert_eq!(
            state.suggest_symbolic_offset(
                Some(Addr(0x1000)),
                Addr(0x00FC),
                OffsetAddressing::ZeroPage,
            ),
            SymbolicOffsetSuggestion {
                expression: "zp_ptr + 1".to_string(),
                default_is_global: true,
            }
        );

        // 2. Screen stride on Code instruction -> global true
        assert_eq!(
            state.suggest_symbolic_offset(
                Some(Addr(0x1002)),
                Addr(0x0428),
                OffsetAddressing::Absolute,
            ),
            SymbolicOffsetSuggestion {
                expression: "SCREEN_RAM + 40".to_string(),
                default_is_global: true,
            }
        );

        // 3. RTS dispatch entry on LoHiAddress table -> global false
        assert_eq!(
            state.suggest_symbolic_offset(
                Some(Addr(0x1005)),
                Addr(0xC0FF),
                OffsetAddressing::Absolute,
            ),
            SymbolicOffsetSuggestion {
                expression: "sub_C100 - 1".to_string(),
                default_is_global: false,
            }
        );

        // 4. Existing Tier 1 overrides heuristic with global = false
        state.annotations.update(Location::Offset(2), |e| {
            e.operand_offset = Some(SymbolicOffset {
                base: SymbolicOffsetBase::Location(Location::external_base(Addr(0x0400))),
                offset: 40,
                radix: OffsetRadix::Hex,
            });
        });
        assert_eq!(
            state.suggest_symbolic_offset(
                Some(Addr(0x1002)),
                Addr(0x0428),
                OffsetAddressing::Absolute,
            ),
            SymbolicOffsetSuggestion {
                expression: "SCREEN_RAM + $28".to_string(),
                default_is_global: false,
            }
        );
    }

    #[test]
    fn test_plain_user_label_validation_rejects_corrupt_syntax_and_normalizes_local_prefixes() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        state.raw_data = vec![0xEA; 0x30];
        state.block_types = vec![BlockType::Code; 0x30];
        state.insert_typed_user_labels(&[
            (0x00FB, "zp_ptr", LabelType::UserDefined),
            (0x1000, "irq_scope", LabelType::Subroutine),
            (0x1010, "local_base", LabelType::LocalUserDefined),
        ]);
        state
            .annotations
            .update(Location::Offset(0), |e| e.scope = Some(0x20));

        // 1. Corrupt plain global labels (`LabelLocality::Global`) rejected by both validator & mutator
        for bad_global in [
            "(foo)",
            "foo:bar",
            "a..b",
            "123",
            "foo!bar",
            "my label",
            "$0400",
            ".dot_global",
            "@at_global",
            "0abc",
        ] {
            assert!(
                state
                    .create_set_user_label_command(Addr(0x1004), bad_global, LabelLocality::Global)
                    .is_err(),
                "create_set_user_label_command should reject '{bad_global}'"
            );
            assert!(
                state
                    .validate_user_label_or_address_offset(
                        Addr(0x1004),
                        bad_global,
                        LabelLocality::Global,
                        None,
                    )
                    .is_err(),
                "validate_user_label_or_address_offset should reject '{bad_global}'"
            );
            assert!(
                state
                    .apply_user_label_or_address_offset(
                        Addr(0x1004),
                        bad_global,
                        LabelLocality::Global,
                        None,
                    )
                    .is_err(),
                "apply_user_label_or_address_offset should reject '{bad_global}'"
            );
            assert!(
                !state.labels.contains_key(&Location::Offset(4)),
                "Failed label '{bad_global}' must not mutate state.labels"
            );
        }

        // 2. Corrupt local labels (`LabelLocality::Local`) rejected even after single prefix strip
        for bad_local in [
            "(foo)", "foo:bar", "a..b", "123", "_1", ".1", "@1", "..loop", "@@loop", ".", "@", "_",
        ] {
            assert!(
                state
                    .create_set_user_label_command(Addr(0x1004), bad_local, LabelLocality::Local)
                    .is_err(),
                "Local label validation should reject '{bad_local}'"
            );
            assert!(
                state
                    .validate_user_label_or_address_offset(
                        Addr(0x1004),
                        bad_local,
                        LabelLocality::Local,
                        None,
                    )
                    .is_err(),
                "validate_user_label_or_address_offset(local) should reject '{bad_local}'"
            );
        }

        // 3. Duplicate label rejected by `validate_user_label_or_address_offset` without mutating
        assert!(
            state
                .validate_user_label_or_address_offset(
                    Addr(0x1004),
                    "zp_ptr",
                    LabelLocality::Global,
                    None,
                )
                .is_err()
        );

        // 4. Valid local labels normalize optional single `_`, `.`, or `@` prefix to canonical name
        for raw_local in ["loop_1", "_loop_1", ".loop_1", "@loop_1"] {
            state
                .validate_user_label_or_address_offset(
                    Addr(0x1004),
                    raw_local,
                    LabelLocality::Local,
                    None,
                )
                .expect("valid local label should pass validation");
            state
                .apply_user_label_or_address_offset(
                    Addr(0x1004),
                    raw_local,
                    LabelLocality::Local,
                    None,
                )
                .expect("valid local label should apply");
            let applied = &state
                .labels
                .get(&Location::Offset(4))
                .expect("local label should exist at $1004")[0];
            assert_eq!(applied.name, "loop_1");
            assert_eq!(applied.label_type, LabelType::LocalUserDefined);
        }

        // 5. Clearing via `""` or whitespace `"   "` validates and clears cleanly
        state
            .validate_user_label_or_address_offset(Addr(0x1004), "", LabelLocality::Global, None)
            .expect("empty input should validate as clear operation");
        state
            .apply_user_label_or_address_offset(Addr(0x1004), "   ", LabelLocality::Global, None)
            .expect("whitespace input should clear label");
        assert!(!state.labels.contains_key(&Location::Offset(4)));

        // 6. `validate_user_label_or_address_offset` honors `site_addr` scope for offset expressions
        assert!(
            state
                .validate_user_label_or_address_offset(
                    Addr(0x1011),
                    "_local_base + 1",
                    LabelLocality::Global,
                    Some(Addr(0x1005)),
                )
                .is_ok()
        );
        assert!(
            state
                .validate_user_label_or_address_offset(
                    Addr(0x1025),
                    "_local_base + $15",
                    LabelLocality::Global,
                    None,
                )
                .is_err(),
            "Scoped _local_base must not validate outside scope when site_addr is None"
        );
    }

    #[test]
    fn test_is_symbolic_clear_input_balanced_and_unbalanced_parentheses() {
        for clear_tok in [
            "",
            "   ",
            "()",
            "( ( ) )",
            "0",
            "(0)",
            "( (0) )",
            "+0",
            "-0",
            "$0",
            "0x0",
            "0X0",
            "( + $0 )",
            "( - 0x0 )",
        ] {
            assert!(
                AppState::is_symbolic_clear_input(clear_tok),
                "Expected '{clear_tok}' to be recognized as symbolic clear input"
            );
        }

        let state = AppState::new();
        for non_clear in ["(0", "0)", "((0)", "(0) + (0)", "$0000", "zp_ptr"] {
            assert!(
                !AppState::is_symbolic_clear_input(non_clear),
                "'{non_clear}' must NOT be treated as a clear input"
            );
        }
        for unbalanced in ["(0", "0)", "((0)", "(0) + (0)"] {
            assert!(
                state
                    .parse_symbolic_offset_input(
                        unbalanced,
                        Addr(0x00FC),
                        OffsetAddressing::Absolute,
                        None
                    )
                    .is_err(),
                "Unbalanced input '{unbalanced}' must return Err"
            );
        }
    }

    #[test]
    fn test_performance_64k_symbolic_offset_range_scopes_and_split_tables() {
        let state = AppState::build_64k_symbolic_offset_fixture();

        // Verify `O(log S)` `enclosing_scope_for_address` boundary exactness
        assert_eq!(state.enclosing_scope_for_address(Addr(0x0FFF)), None);
        assert_eq!(
            state.enclosing_scope_for_address(Addr(0x1000)),
            Some(AddrSpan {
                start: Addr(0x1000),
                end: Addr(0x1020),
            })
        );
        assert_eq!(
            state.enclosing_scope_for_address(Addr(0x1020)),
            Some(AddrSpan {
                start: Addr(0x1000),
                end: Addr(0x1020),
            })
        );
        assert_eq!(state.enclosing_scope_for_address(Addr(0x1021)), None);

        let split_targets = state.effective_targets_with_pair_in_range(Addr(0x4000), Addr(0x41FF));
        assert_eq!(split_targets.len(), 256);
        assert_eq!(
            split_targets[0],
            OperandTargetSite {
                site_location: Location::Offset(0x4000),
                site_addr: Addr(0x4000),
                raw_target: Addr(0x7FFF),
                is_zero_page_mode: false,
                second_pair_location: Some(Location::Offset(0x4100)),
                second_pair_addr: Some(Addr(0x4100)),
            }
        );
        assert_eq!(
            split_targets[255],
            OperandTargetSite {
                site_location: Location::Offset(0x40FF),
                site_addr: Addr(0x40FF),
                raw_target: Addr(0x8FEF),
                is_zero_page_mode: false,
                second_pair_location: Some(Location::Offset(0x41FF)),
                second_pair_addr: Some(Addr(0x41FF)),
            }
        );

        let mut cache = SymbolicBaseCache::default();
        let zero_scope = state.enclosing_scope_for_address(Addr(0x6000));
        assert_eq!(
            state
                .parse_symbolic_offset_input_cached(
                    "big_struct",
                    Addr(0x6000),
                    OffsetAddressing::Absolute,
                    zero_scope,
                    &mut cache,
                )
                .expect("cached symbolic offset lookup should succeed"),
            None
        );

        let mut resolved_fields = 0usize;
        for addr_u16 in 0x6001u16..=0x61FFu16 {
            let addr = Addr(addr_u16);
            let scope = state.enclosing_scope_for_address(addr);
            let parsed = state
                .parse_symbolic_offset_input_cached(
                    "big_struct",
                    addr,
                    OffsetAddressing::Absolute,
                    scope,
                    &mut cache,
                )
                .expect("cached symbolic offset lookup should succeed");
            assert_eq!(
                parsed,
                Some(SymbolicOffset {
                    base: SymbolicOffsetBase::Location(Location::Offset(0x6000)),
                    offset: (addr_u16 - 0x6000) as i16,
                    radix: OffsetRadix::Decimal,
                })
            );
            resolved_fields += 1;
        }
        assert_eq!(resolved_fields, 511);
    }

    #[test]
    fn test_system_labels_suggest_resolve_and_restore_on_offset_clear() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        state.settings.all_labels = true;
        state
            .settings
            .enabled_features
            .insert("Lower Page".to_string(), true);
        // $1000: STA $0428 (8D 28 04), $1003: JSR $FF84 (20 84 FF), $1006: RTS (60)
        state.raw_data = vec![0x8D, 0x28, 0x04, 0x20, 0x84, 0xFF, 0x60];
        state.block_types = vec![BlockType::Code; state.raw_data.len()];
        state.load_system_assets();
        let _ = state.perform_analysis();

        let loc_0400 = Location::external_base(Addr(0x0400));
        let loc_ff81 = Location::external_base(Addr(0xFF81));
        let loc_ff84 = Location::external_base(Addr(0xFF84));
        let loc_ffd2 = Location::external_base(Addr(0xFFD2));

        // Unreferenced `$0400` (`SCREEN_MEM`) and `$FF81` (`KERNAL_CINT`) stay out of `state.labels`.
        assert!(!state.labels.contains_key(&loc_0400));
        assert!(!state.labels.contains_key(&loc_ff81));
        assert_eq!(
            state
                .labels
                .get(&loc_ff84)
                .and_then(|v| v.first())
                .map(|l| l.name.as_str()),
            Some("KERNAL_IOINIT")
        );

        // Unreferenced platform base (`KERNAL_CHROUT` at `$FFD2`) formats as `"KERNAL_CHROUT + 1"`
        // even when `$FFD3` has zero code XRefs so `$FFD2` remains only in `system_labels`.
        let unref_sym = state
            .apply_user_label_or_address_offset(
                Addr(0xFFD3),
                "KERNAL_CHROUT + 1",
                LabelLocality::Global,
                None,
            )
            .expect("label/offset validation should succeed")
            .expect("non-empty clearing action should return command");
        assert!(!state.labels.contains_key(&loc_ffd2));
        assert_eq!(
            state.format_symbolic_offset(unref_sym, None, OffsetAddressing::Absolute),
            "KERNAL_CHROUT + 1"
        );
        assert_eq!(
            state.suggest_symbolic_offset(None, Addr(0xFFD3), OffsetAddressing::Absolute),
            SymbolicOffsetSuggestion {
                expression: "KERNAL_CHROUT + 1".to_string(),
                default_is_global: true,
            }
        );
        state.apply_address_offsets(&[(Addr(0xFFD3), None)], None);

        // Suggest `SCREEN_MEM + 40` from `state.system_labels` on `STA $0428`.
        assert_eq!(
            state.suggest_symbolic_offset(
                Some(Addr(0x1000)),
                Addr(0x0428),
                OffsetAddressing::Absolute,
            ),
            SymbolicOffsetSuggestion {
                expression: "SCREEN_MEM + 40".to_string(),
                default_is_global: true,
            }
        );

        // Suggestion and base resolution skip excluded addresses.
        state.excluded_addresses.insert(Addr(0x0400));
        assert_eq!(
            state.suggest_symbolic_offset(
                Some(Addr(0x1000)),
                Addr(0x0428),
                OffsetAddressing::Absolute,
            ),
            SymbolicOffsetSuggestion {
                expression: "SYS_TAPEBUF + 236".to_string(),
                default_is_global: true,
            }
        );
        assert!(
            state
                .parse_symbolic_offset_input(
                    "SCREEN_MEM + 40",
                    Addr(0x0428),
                    OffsetAddressing::Absolute,
                    None
                )
                .is_err()
        );
        state.excluded_addresses.remove(&Addr(0x0400));

        // Parse and apply `"SCREEN_MEM + 40"`, emitting `SCREEN_MEM = $0400` and `sta SCREEN_MEM + 40`.
        let parsed = state
            .parse_symbolic_offset_input(
                "SCREEN_MEM + 40",
                Addr(0x0428),
                OffsetAddressing::Absolute,
                None,
            )
            .expect("valid absolute symbolic offset should parse");
        state.apply_address_offsets(&[(Addr(0x0428), parsed)], Some(Addr(0x1000)));
        assert!(state.disassembly.iter().any(|l| {
            l.external_label_address == Some(Addr(0x0400)) && l.mnemonic.contains("SCREEN_MEM")
        }));
        let sta_line = state
            .disassembly
            .iter()
            .find(|l| l.address == Addr(0x1000) && !l.bytes.is_empty())
            .expect("disassembly line at $1000 should exist");
        assert_eq!(sta_line.operand, "SCREEN_MEM + 40");

        // Set `KERNAL_CINT + 3` on `$FF84`, then clear it and check that `KERNAL_IOINIT` returns.
        state
            .apply_user_label_or_address_offset(
                Addr(0xFF84),
                "KERNAL_CINT + 3",
                LabelLocality::Global,
                None,
            )
            .expect("label/offset operation should succeed");
        let jsr_ff84 = state
            .disassembly
            .iter()
            .find(|l| l.address == Addr(0x1003) && !l.bytes.is_empty())
            .expect("disassembly line at $1003 should exist");
        assert_eq!(jsr_ff84.operand, "KERNAL_CINT + 3");

        state.apply_address_offsets(&[(Addr(0xFF84), None)], None);
        assert_eq!(
            state
                .labels
                .get(&loc_ff84)
                .and_then(|v| v.first())
                .map(|l| (&l.name as &str, &l.kind)),
            Some(("KERNAL_IOINIT", &LabelKind::System))
        );
        let jsr_restored = state
            .disassembly
            .iter()
            .find(|l| l.address == Addr(0x1003) && !l.bytes.is_empty())
            .expect("disassembly line at $1003 should exist");
        assert_eq!(jsr_restored.operand, "KERNAL_IOINIT");

        // With `auto_analyze = false`, binding `KERNAL_CHROUT + 1` materializes `KERNAL_CHROUT = $ffd2`
        // for disassembly and reverses cleanly on undo/redo.
        let mut manual = AppState::new();
        manual.set_origin(Addr(0x1000));
        manual.settings.all_labels = true;
        manual.raw_data = vec![0x20, 0xD3, 0xFF, 0x60]; // JSR $FFD3; RTS
        manual.block_types = vec![BlockType::Code; 4];
        manual.load_system_assets();
        let _ = manual.perform_analysis();
        manual.settings.auto_analyze = false;
        assert!(!manual.labels.contains_key(&loc_ffd2));

        let ffd3_sym = manual
            .parse_symbolic_offset_input(
                "KERNAL_CHROUT + 1",
                Addr(0xFFD3),
                OffsetAddressing::Absolute,
                None,
            )
            .expect("valid absolute symbolic offset should parse");
        manual.apply_address_offsets(&[(Addr(0xFFD3), ffd3_sym)], Some(Addr(0x1000)));
        assert!(manual.disassembly.iter().any(|l| {
            l.external_label_address == Some(Addr(0xFFD2)) && l.mnemonic.contains("KERNAL_CHROUT")
        }));
        let manual_jsr = manual
            .disassembly
            .iter()
            .find(|l| l.address == Addr(0x1000) && !l.bytes.is_empty())
            .expect("disassembly line at $1000 should exist");
        assert_eq!(manual_jsr.operand, "KERNAL_CHROUT + 1");

        manual.undo_last_command();
        assert!(!manual.labels.contains_key(&loc_ffd2));
        manual.redo_last_command();
        assert!(manual.labels.contains_key(&loc_ffd2));
    }

    #[test]
    fn test_symbolic_offset_pre_label_suggest_parse_and_format() {
        let mut state = AppState::new();
        // Base [0, 4) @ $0801: LDA $0804,X (BD 04 08), NOP -> physical R1 start is $0805!
        // R1 [4, 8) @ $0334: pre_label = "stub_src", RTS
        // R2 [8, 12) @ $0334: (ambiguous overlay)
        state.raw_data = vec![
            0xBD, 0x04, 0x08, 0xEA, // Base [0, 4) @ $0801..=$0804
            0x60, 0xEA, 0xEA, 0xEA, // R1 [4, 8) @ $0334 (phys $0805)
            0x60, 0xEA, 0xEA, 0xEA, // R2 [8, 12) @ $0334
        ];
        state.block_types = vec![BlockType::Code; state.raw_data.len()];
        state.address_map = AddressMap::try_new(
            Addr(0x0801),
            vec![
                AddressRegion {
                    id: RegionId(1),
                    file_start: 4,
                    file_end: 8,
                    kind: RegionKind::Relocated {
                        runtime_origin: Addr(0x0334),
                    },
                    name: Some("R1".to_string()),
                    pre_label: Some("stub_src".to_string()),
                    disallow_inward: false,
                    disallow_outward: false,
                },
                AddressRegion {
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
                },
            ],
            state.raw_data.len(),
        )
        .expect("valid address map");

        // 1. Suggests `stub_src - 1` for LDA $0804,X at $0801
        let suggestion = state.suggest_symbolic_offset(
            Some(Addr(0x0801)),
            Addr(0x0804),
            OffsetAddressing::Absolute,
        );
        assert_eq!(suggestion.expression, "stub_src - 1");

        // 2. Parses `stub_src - 1` into SymbolicOffsetBase::PreLabel(R1) and formats back
        let parsed = state
            .parse_symbolic_offset_input(
                "stub_src - 1",
                Addr(0x0804),
                OffsetAddressing::Absolute,
                None,
            )
            .expect("stub_src - 1 must parse")
            .expect("non-zero offset");
        assert_eq!(parsed.base, SymbolicOffsetBase::PreLabel(RegionId(1)));
        assert_eq!(parsed.offset, -1);
        assert_eq!(
            state.format_symbolic_offset(parsed, Some(Addr(0x0801)), OffsetAddressing::Absolute),
            "stub_src - 1"
        );

        // 3. Rejects ambiguous numeric base `$0334`
        let ambig_err = state.parse_symbolic_offset_input(
            "$0334 + 1",
            Addr(0x0335),
            OffsetAddressing::Absolute,
            None,
        );
        assert!(ambig_err.is_err(), "Ambiguous numeric base $0334 must fail");

        // 4. finalize_symbolic_mutation_batch with auto_analyze = false must NOT materialize host
        //    system_labels onto Isolated external locations
        state.settings.auto_analyze = false;
        state.system_labels.insert(
            Addr(0x0400),
            vec![Label {
                name: "SCREEN_MEM".to_string(),
                kind: LabelKind::System,
                label_type: LabelType::Predefined,
            }],
        );
        let iso_400 = Location::external_isolated(Addr(0x0400), RegionId(1));
        state.apply_operand_offsets(&[(
            Addr(0x0801),
            Some(SymbolicOffset {
                base: SymbolicOffsetBase::Location(iso_400),
                offset: 1,
                radix: OffsetRadix::Decimal,
            }),
        )]);
        assert!(
            !state.labels.contains_key(&iso_400),
            "Isolated location must not receive Base host system labels"
        );
    }
}
