//! Static control-flow and data-reference analyzer for MOS 6502 binaries.
//!
//! Scans [`AppState`] blocks to decode 6502 instructions, pointer tables, and indirect vectors.
//! Redirects active [`SymbolicOffset`](crate::state::SymbolicOffset) targets to `sym.base`,
//! generates canonical [`LabelType`] auto-labels, builds typed cross-references, and runs
//! reachability analysis ([`flow_analyze`]).

use crate::cpu::{AddressingMode, Opcode};
use crate::disassembler::symbols::{
    resolve_effective_symbolic_offset_for_mode, resolve_split_pair_effective_symbolic_offset,
};
use crate::state::{
    Addr, AppState, BlockType, ExternalSpace, ImmediateFormat, Label, LabelKind, LabelType,
    Location, OffsetAddressing, ResolutionTarget, XRef, XRefKind,
};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::ops::Range;

/// Contains the generated label map and typed cross-reference index from [`analyze`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnalysisResult {
    /// Location-keyed map of preserved user/system labels and generated [`LabelKind::Auto`] labels.
    pub labels: BTreeMap<Location, Vec<Label>>,
    /// Inverted index that maps each target [`Location`] to a sorted, deduplicated [`XRef`] list.
    pub cross_refs: BTreeMap<Location, Vec<XRef>>,
}

/// Stores incoming [`XRef`] edges and the first observed [`LabelType`] for a target location.
struct UsageData {
    xrefs: Vec<XRef>,
    label_type: LabelType,
}

enum AnalyzedTarget {
    Location(Location, LabelType),
    Ambiguous,
}

/// Checks Tier 1 (`operand_offset`) on `site_loc` independently of target space resolution.
#[must_use]
fn resolve_tier1_target(
    site_loc: Location,
    raw_target: Addr,
    label_type: LabelType,
    addressing: OffsetAddressing,
    state: &AppState,
) -> Option<AnalyzedTarget> {
    let sym = state
        .annotations
        .get(site_loc)
        .and_then(|e| e.operand_offset)
        .filter(|sym| {
            sym.matches_target(raw_target, &state.address_map)
                && (!addressing.is_zero_page()
                    || sym
                        .base_addr(&state.address_map)
                        .is_some_and(|b| b.0 <= 0x00FF))
        })?;
    let base_loc = sym.base.to_location();
    let base_addr = sym.base_addr(&state.address_map).unwrap_or(raw_target);
    Some(AnalyzedTarget::Location(
        base_loc,
        label_type.normalize_for_address(base_addr),
    ))
}

/// Resolves `raw_target` from `site_loc` through [`AddressMap::resolve_target`] and redirects to
/// `sym.base` when an active [`SymbolicOffset`](crate::state::SymbolicOffset) applies.
///
/// Withholds auto-label and cross-reference generation when `resolve_target` returns
/// [`ResolutionTarget::Ambiguous`] (unless explicitly overridden by a Tier 1 `operand_offset`).
#[must_use]
fn resolve_analyzed_target(
    site_loc: Location,
    raw_target: Addr,
    label_type: LabelType,
    addressing: OffsetAddressing,
    state: &AppState,
) -> AnalyzedTarget {
    let pinned_space = state
        .annotations
        .get(site_loc)
        .and_then(|e| e.target_region);
    match state.address_map.resolve_target(
        site_loc.offset(),
        raw_target,
        pinned_space,
        state.raw_data.len(),
    ) {
        ResolutionTarget::Location(resolved_loc) => {
            if let Some(sym) = resolve_effective_symbolic_offset_for_mode(
                site_loc,
                resolved_loc,
                raw_target,
                addressing,
                &state.labels,
                &state.annotations,
                &state.address_map,
            ) {
                let base_loc = sym.base.to_location();
                let base_addr = sym.base_addr(&state.address_map).unwrap_or(raw_target);
                AnalyzedTarget::Location(base_loc, label_type.normalize_for_address(base_addr))
            } else if matches!(resolved_loc, Location::PreLabel(_)) {
                AnalyzedTarget::Location(resolved_loc, label_type.normalize_for_address(raw_target))
            } else {
                AnalyzedTarget::Location(resolved_loc, label_type)
            }
        }
        ResolutionTarget::Ambiguous(_) => {
            resolve_tier1_target(site_loc, raw_target, label_type, addressing, state)
                .unwrap_or(AnalyzedTarget::Ambiguous)
        }
    }
}

/// Computes a globally unique auto-label name, suffixing collisions with `_r{id}` / `_base` / `_ext` / `_r{id}_pre`
/// (plus a numeric tie-breaker if that suffix is already taken by another label).
#[must_use]
fn allocate_unique_auto_name(
    loc: Location,
    base_name: String,
    collides: bool,
    state: &AppState,
    used_names: &mut HashSet<String>,
) -> String {
    if !collides {
        used_names.insert(base_name.clone());
        return base_name;
    }

    let suffix = match loc {
        Location::Offset(off) => match state.address_map.region_at_offset(off) {
            Some(region) => format!("_r{}", region.id.0),
            None => "_base".to_string(),
        },
        Location::External {
            space: ExternalSpace::Base,
            ..
        } => "_ext".to_string(),
        Location::External {
            space: ExternalSpace::Isolated(rid),
            ..
        } => format!("_r{}_ext", rid.0),
        Location::PreLabel(rid) => format!("_r{}_pre", rid.0),
    };

    let base_candidate = format!("{base_name}{suffix}");
    let final_name = if !used_names.contains(&base_candidate) {
        base_candidate
    } else {
        let mut n = 2usize;
        loop {
            let try_name = format!("{base_candidate}_{n}");
            if !used_names.contains(&try_name) {
                break try_name;
            }
            n += 1;
        }
    };
    used_names.insert(final_name.clone());
    final_name
}

/// Runs a full static analysis pass over `state` and returns generated labels and cross-references.
///
/// The analyzer executes four stages:
///
/// 1. **Linear scan**: Decodes [`BlockType::Code`] instructions and address tables within each
///    addressable region span (skipping `NonAddressable` spans and breaking hard at region
///    boundaries), routing any active [`SymbolicOffset`](crate::state::SymbolicOffset) reference to
///    `sym.base`.
/// 2. **Return-stub promotion**: Promotes jump and branch targets that start with `RTS` (`$60`)
///    or `RTI` (`$40`) to [`LabelType::Return`].
/// 3. **Immediate byte offsets**: Records [`XRefKind::Offset`] edges for `LowByte` and `HighByte`
///    immediates, redirecting displaced pointers to `sym.base`.
/// 4. **Normalization**: Sorts and deduplicates [`XRef`] lists by `(from, from_offset, kind)` and
///    generates globally unique auto-labels while preserving user and Base Space system labels.
#[must_use]
pub fn analyze(state: &AppState) -> AnalysisResult {
    let mut usage_map: BTreeMap<Location, UsageData> = BTreeMap::new();
    let mut pc = 0;
    let data_len = state.raw_data.len();

    while pc < data_len {
        let span_end = state.address_map.span_end_at(pc, data_len);
        let Some(pc_addr) = state.address_map.offset_to_addr(pc) else {
            // Skip `RegionKind::NonAddressable` spans completely.
            pc = span_end;
            continue;
        };

        let current_type = state
            .block_types
            .get(pc)
            .copied()
            .unwrap_or(BlockType::Code);

        match current_type {
            BlockType::Code => {
                let opcode_byte = state.raw_data[pc];
                let Some(opcode) = &state.disassembler.opcodes[opcode_byte as usize] else {
                    pc += 1;
                    continue;
                };
                if opcode.illegal && !state.settings.use_illegal_opcodes {
                    pc += 1;
                    continue;
                }

                // Consume the signature byte for 2-byte `BRK` when the next byte is in the same
                // region (`pc + 1 < span_end`) and also `Code`.
                if opcode.mnemonic == "BRK"
                    && !state.settings.brk_single_byte
                    && pc + 1 < span_end
                    && state.block_types.get(pc + 1) == Some(&BlockType::Code)
                {
                    pc += 2;
                    continue;
                }

                let size = opcode.size as usize;
                let all_code = pc + size <= span_end
                    && (1..size).all(|i| state.block_types.get(pc + i) == Some(&BlockType::Code));

                if all_code {
                    analyze_instruction(
                        state,
                        opcode,
                        &state.raw_data[pc + 1..pc + size],
                        pc,
                        pc_addr,
                        &mut usage_map,
                    );
                    pc += size;
                } else {
                    pc += 1;
                }
            }
            BlockType::Address => {
                if has_unsplit_pair(state, pc, BlockType::Address) {
                    let low = state.raw_data[pc];
                    let high = state.raw_data[pc + 1];
                    let val = Addr(u16::from(high) << 8 | u16::from(low));
                    let target = resolve_analyzed_target(
                        Location::Offset(pc),
                        val,
                        LabelType::AbsoluteAddress,
                        OffsetAddressing::Absolute,
                        state,
                    );
                    update_usage(
                        &mut usage_map,
                        &target,
                        XRef::new_with_offset(pc_addr, pc, XRefKind::Offset),
                    );
                    pc += 2;
                } else {
                    pc += 1;
                }
            }
            BlockType::DataWord => {
                if has_unsplit_pair(state, pc, BlockType::DataWord) {
                    pc += 2;
                } else {
                    pc += 1;
                }
            }
            BlockType::LoHiAddress => {
                let count = contiguous_block_len(state, pc, BlockType::LoHiAddress);
                analyze_split_address_table(state, pc, count, true, &mut usage_map);
                pc += count;
            }
            BlockType::HiLoAddress => {
                let count = contiguous_block_len(state, pc, BlockType::HiLoAddress);
                analyze_split_address_table(state, pc, count, false, &mut usage_map);
                pc += count;
            }
            BlockType::LoHiWord | BlockType::HiLoWord => {
                pc += contiguous_block_len(state, pc, current_type);
            }
            _ => {
                pc += 1;
            }
        }
    }

    promote_return_labels(state, &mut usage_map);

    let mut labels: BTreeMap<Location, Vec<Label>> = BTreeMap::new();
    let mut cross_refs: BTreeMap<Location, Vec<XRef>> = BTreeMap::new();

    // Record immediate low-byte and high-byte pointer references.
    for (site_loc, entry) in state.annotations.iter() {
        let Some(ImmediateFormat::LowByte(target_addr) | ImmediateFormat::HighByte(target_addr)) =
            &entry.immediate_format
        else {
            continue;
        };
        let Some(site_addr) = state.location_to_addr(site_loc) else {
            continue;
        };
        let target = resolve_analyzed_target(
            site_loc,
            *target_addr,
            LabelType::Pointer,
            OffsetAddressing::Absolute,
            state,
        );
        let xref = match site_loc {
            Location::Offset(off) => XRef::new_with_offset(site_addr, off, XRefKind::Offset),
            Location::External { .. } => XRef::new(site_addr, XRefKind::Offset),
            Location::PreLabel(_) => continue,
        };
        update_usage(&mut usage_map, &target, xref);
    }

    // Pre-seed global symbol namespace with all `User` labels and all `AddressRegion::pre_label`s.
    let mut used_names: HashSet<String> = HashSet::new();
    for region in state.address_map.regions() {
        if let Some(pre) = region.pre_label.as_ref().filter(|s| !s.is_empty()) {
            used_names.insert(pre.clone());
        }
    }
    for label_vec in state.labels.values() {
        for label in label_vec {
            if label.kind == LabelKind::User {
                used_names.insert(label.name.clone());
            }
        }
    }

    let mut pending_autos: Vec<(Location, LabelType, String)> = Vec::new();
    let mut base_name_counts: HashMap<String, usize> = HashMap::new();

    // Normalize cross-references, preserve user/system labels, and queue auto-label generation.
    for (loc, usage) in usage_map {
        let Some(addr) = state.location_to_addr(loc) else {
            continue;
        };
        let mut refs = usage.xrefs;
        let first_type = usage.label_type;
        let mut loc_labels = Vec::new();
        let is_base_space = match loc {
            Location::Offset(off) => state.address_map.region_at_offset(off).is_none(),
            Location::External { space, .. } => space == ExternalSpace::Base,
            Location::PreLabel(_) => false,
        };
        let is_excluded = state.user_excluded_addresses.contains(&loc)
            || match loc {
                Location::Offset(_) => is_base_space && state.excluded_addresses.contains(&addr),
                Location::External {
                    space: ExternalSpace::Base,
                    ..
                } => state.excluded_addresses.contains(&addr),
                Location::External {
                    space: ExternalSpace::Isolated(_),
                    ..
                } => false,
                Location::PreLabel(_) => {
                    state.excluded_addresses.contains(&addr)
                        || state
                            .user_excluded_addresses
                            .contains(&Location::external_base(addr))
                }
            };

        if !refs.is_empty() {
            refs.sort_unstable();
            refs.dedup();
            cross_refs.insert(loc, refs);
        }

        if let Some(existing_vec) = state.labels.get(&loc) {
            for existing in existing_vec {
                if existing.kind == LabelKind::User {
                    loc_labels.push(existing.clone());
                }
            }
        }
        if loc_labels.is_empty()
            && let Location::PreLabel(rid) = loc
            && let Some(pre) = state
                .address_map
                .region_by_id(rid)
                .and_then(|r| r.pre_label.as_ref())
                .filter(|s| !s.is_empty())
        {
            loc_labels.push(Label {
                name: pre.clone(),
                label_type: LabelType::UserDefined,
                kind: LabelKind::User,
            });
        }

        if !is_excluded && is_base_space {
            if let Some(sys_vec) = state.system_labels.get(&addr).filter(|v| !v.is_empty()) {
                for sys in sys_vec {
                    used_names.insert(sys.name.clone());
                    loc_labels.push(sys.clone());
                }
            } else if let Some(existing_vec) = state.labels.get(&loc) {
                for existing in existing_vec {
                    if existing.kind == LabelKind::System {
                        used_names.insert(existing.name.clone());
                        loc_labels.push(existing.clone());
                    }
                }
            }
        }

        if loc_labels.is_empty() && !is_excluded {
            let final_type = if matches!(loc, Location::External { .. })
                && matches!(
                    first_type,
                    LabelType::Jump | LabelType::Subroutine | LabelType::Branch | LabelType::Return
                ) {
                LabelType::ExternalJump
            } else {
                first_type
            };
            let base_name = final_type.format_label(addr.0);
            *base_name_counts.entry(base_name.clone()).or_insert(0) += 1;
            pending_autos.push((loc, final_type, base_name));
        }

        if !loc_labels.is_empty() {
            labels.insert(loc, loc_labels);
        }
    }

    // Preserve unreferenced user-defined labels.
    for (&loc, label_vec) in &state.labels {
        if labels.contains_key(&loc) {
            continue;
        }
        if let Location::PreLabel(rid) = loc
            && state.address_map.region_by_id(rid).is_none()
        {
            continue;
        }
        let preserved: Vec<Label> = label_vec
            .iter()
            .filter(|l| l.kind == LabelKind::User)
            .cloned()
            .collect();
        if !preserved.is_empty() {
            labels.insert(loc, preserved);
        }
    }
    for region in state.address_map.regions() {
        let pre_loc = Location::PreLabel(region.id);
        if !labels.contains_key(&pre_loc)
            && let Some(pre) = region.pre_label.as_ref().filter(|s| !s.is_empty())
        {
            labels.insert(
                pre_loc,
                vec![Label {
                    name: pre.clone(),
                    label_type: LabelType::UserDefined,
                    kind: LabelKind::User,
                }],
            );
        }
    }

    // Emit globally unique auto-labels in deterministic `Location` order.
    for (loc, final_type, base_name) in pending_autos {
        let collides = base_name_counts.get(&base_name).copied().unwrap_or(0) > 1
            || used_names.contains(&base_name);
        let name = allocate_unique_auto_name(loc, base_name, collides, state, &mut used_names);
        labels.entry(loc).or_default().push(Label {
            name,
            label_type: final_type,
            kind: LabelKind::Auto,
        });
    }

    AnalysisResult { labels, cross_refs }
}

/// Returns `true` when `pc` and `pc + 1` both have `block_type` inside the same region span
/// with no virtual splitter between them.
#[must_use]
fn has_unsplit_pair(state: &AppState, pc: usize, block_type: BlockType) -> bool {
    let span_end = state.address_map.span_end_at(pc, state.raw_data.len());
    pc + 2 <= span_end
        && state.block_types.get(pc) == Some(&block_type)
        && state.block_types.get(pc + 1) == Some(&block_type)
        && !state.is_virtual_splitter_at_offset(pc + 1)
}

/// Returns the byte length of the contiguous split-table `block_type` sub-block starting at `pc`,
/// stopping at [`AddressRegion`](crate::state::AddressRegion) boundaries, virtual splitters, and
/// user line/side comments via [`AppState::is_split_table_subblock_boundary_at_offset`].
///
/// Sharing [`AppState::is_split_table_subblock_boundary_at_offset`] guarantees that adjacent
/// `LoHiAddress` or `HiLoAddress` tables separated solely by a user comment pair `(lo, hi)` bytes
/// identically across the analyzer, `AppState`, and `disassembler::handlers`.
#[must_use]
fn contiguous_block_len(state: &AppState, pc: usize, block_type: BlockType) -> usize {
    let span_end = state.address_map.span_end_at(pc, state.raw_data.len());
    let mut count = 0;

    while pc + count < span_end && state.block_types.get(pc + count) == Some(&block_type) {
        if count > 0 && state.is_split_table_subblock_boundary_at_offset(pc + count) {
            break;
        }
        count += 1;
    }

    count
}

/// Extracts 16-bit target addresses from a split `LoHiAddress` or `HiLoAddress` table.
///
/// Queries Tier 1 `operand_offset` on both `first_loc` (canonical) and `second_loc` (fallback)
/// before Tier 2 `address_offset`, while emitting strictly **one** [`XRefKind::Offset`] edge from
/// `first_addr` per pair.
fn analyze_split_address_table(
    state: &AppState,
    pc: usize,
    count: usize,
    lo_first: bool,
    usage_map: &mut BTreeMap<Location, UsageData>,
) {
    let pair_count = count / 2;

    for i in 0..pair_count {
        let first_off = pc + i;
        let second_off = pc + pair_count + i;
        let Some(first_addr) = state.address_map.offset_to_addr(first_off) else {
            continue;
        };
        let first = state.raw_data[first_off];
        let second = state.raw_data[second_off];
        let (lo, hi) = if lo_first {
            (first, second)
        } else {
            (second, first)
        };
        let val = Addr(u16::from(hi) << 8 | u16::from(lo));
        let first_loc = Location::Offset(first_off);
        let second_loc = Location::Offset(second_off);
        let pinned_space = state
            .annotations
            .get(first_loc)
            .and_then(|e| e.target_region)
            .or_else(|| {
                state
                    .annotations
                    .get(second_loc)
                    .and_then(|e| e.target_region)
            });

        let target = match state.address_map.resolve_target(
            Some(first_off),
            val,
            pinned_space,
            state.raw_data.len(),
        ) {
            ResolutionTarget::Location(eff_loc) => {
                if let Some(sym) = resolve_split_pair_effective_symbolic_offset(
                    first_loc,
                    second_loc,
                    eff_loc,
                    val,
                    &state.labels,
                    &state.annotations,
                    &state.address_map,
                ) {
                    let base_loc = sym.base.to_location();
                    let base_addr = sym.base_addr(&state.address_map).unwrap_or(val);
                    AnalyzedTarget::Location(
                        base_loc,
                        LabelType::AbsoluteAddress.normalize_for_address(base_addr),
                    )
                } else if matches!(eff_loc, Location::PreLabel(_)) {
                    AnalyzedTarget::Location(
                        eff_loc,
                        LabelType::AbsoluteAddress.normalize_for_address(val),
                    )
                } else {
                    AnalyzedTarget::Location(eff_loc, LabelType::AbsoluteAddress)
                }
            }
            ResolutionTarget::Ambiguous(_) => resolve_tier1_target(
                first_loc,
                val,
                LabelType::AbsoluteAddress,
                OffsetAddressing::Absolute,
                state,
            )
            .or_else(|| {
                resolve_tier1_target(
                    second_loc,
                    val,
                    LabelType::AbsoluteAddress,
                    OffsetAddressing::Absolute,
                    state,
                )
            })
            .unwrap_or(AnalyzedTarget::Ambiguous),
        };
        update_usage(
            usage_map,
            &target,
            XRef::new_with_offset(first_addr, first_off, XRefKind::Offset),
        );
    }
}

/// Decodes one instruction's operand target address and records its [`LabelType`] and [`XRef`].
fn analyze_instruction(
    state: &AppState,
    opcode: &Opcode,
    operands: &[u8],
    pc: usize,
    address: Addr,
    usage_map: &mut BTreeMap<Location, UsageData>,
) {
    let site_loc = Location::Offset(pc);
    let kind = opcode.xref_kind().unwrap_or(XRefKind::Read);
    let xref = XRef::new_with_offset(address, pc, kind);

    match opcode.mode {
        AddressingMode::Implied
        | AddressingMode::Accumulator
        | AddressingMode::Immediate
        | AddressingMode::Unknown => {}
        AddressingMode::ZeroPage => {
            if let Some(&zp) = operands.first() {
                let target = resolve_analyzed_target(
                    site_loc,
                    Addr(u16::from(zp)),
                    LabelType::ZeroPageAbsoluteAddress,
                    OffsetAddressing::ZeroPage,
                    state,
                );
                update_usage(usage_map, &target, xref);
            }
        }
        AddressingMode::ZeroPageX | AddressingMode::ZeroPageY => {
            if let Some(&zp) = operands.first() {
                let target = resolve_analyzed_target(
                    site_loc,
                    Addr(u16::from(zp)),
                    LabelType::ZeroPageField,
                    OffsetAddressing::ZeroPage,
                    state,
                );
                update_usage(usage_map, &target, xref);
            }
        }
        AddressingMode::Relative => {
            if let Some(&rel) = operands.first() {
                let offset = rel as i8;
                let target_addr = Addr((address.0.wrapping_add(2)).wrapping_add(offset as u16));
                let target = resolve_analyzed_target(
                    site_loc,
                    target_addr,
                    LabelType::Branch,
                    OffsetAddressing::Absolute,
                    state,
                );
                update_usage(usage_map, &target, xref);
            }
        }
        AddressingMode::Absolute => {
            if operands.len() >= 2 {
                let target_addr = Addr(u16::from(operands[1]) << 8 | u16::from(operands[0]));
                let label_type = match opcode.mnemonic {
                    "JSR" => LabelType::Subroutine,
                    "JMP" => LabelType::Jump,
                    _ => LabelType::AbsoluteAddress,
                };
                let target = resolve_analyzed_target(
                    site_loc,
                    target_addr,
                    label_type,
                    OffsetAddressing::Absolute,
                    state,
                );
                update_usage(usage_map, &target, xref);
            }
        }
        AddressingMode::AbsoluteX | AddressingMode::AbsoluteY => {
            if operands.len() >= 2 {
                let target_addr = Addr(u16::from(operands[1]) << 8 | u16::from(operands[0]));
                let target = resolve_analyzed_target(
                    site_loc,
                    target_addr,
                    LabelType::Field,
                    OffsetAddressing::Absolute,
                    state,
                );
                update_usage(usage_map, &target, xref);
            }
        }
        AddressingMode::Indirect => {
            if operands.len() >= 2 {
                let pointer_addr = Addr(u16::from(operands[1]) << 8 | u16::from(operands[0]));
                let ptr_target = resolve_analyzed_target(
                    site_loc,
                    pointer_addr,
                    LabelType::Pointer,
                    OffsetAddressing::Absolute,
                    state,
                );
                update_usage(usage_map, &ptr_target, xref);

                // When `JMP ($xxxx)` resolves unambiguously to an internal 2-byte `BlockType::Address`
                // vector within the same region span, dereference it and record a `Jump` X-ref from `pc`.
                if opcode.mnemonic == "JMP" {
                    let pinned_space = state
                        .annotations
                        .get(site_loc)
                        .and_then(|e| e.target_region);
                    if let ResolutionTarget::Location(Location::Offset(ptr_offset)) = state
                        .address_map
                        .resolve_target(Some(pc), pointer_addr, pinned_space, state.raw_data.len())
                        && has_unsplit_pair(state, ptr_offset, BlockType::Address)
                    {
                        let raw_dest = Addr(
                            u16::from(state.raw_data[ptr_offset + 1]) << 8
                                | u16::from(state.raw_data[ptr_offset]),
                        );
                        let dest_target = resolve_analyzed_target(
                            Location::Offset(ptr_offset),
                            raw_dest,
                            LabelType::Jump,
                            OffsetAddressing::Absolute,
                            state,
                        );
                        let dest_loc = match &dest_target {
                            AnalyzedTarget::Location(loc, _) => Some(*loc),
                            AnalyzedTarget::Ambiguous => None,
                        };
                        update_usage(usage_map, &dest_target, xref);
                        if let Some(loc) = dest_loc
                            && let Some(usage) = usage_map.get_mut(&loc)
                            && usage.label_type == LabelType::AbsoluteAddress
                        {
                            usage.label_type = LabelType::Jump;
                        }
                    }
                }
            }
        }
        AddressingMode::IndirectX | AddressingMode::IndirectY => {
            if let Some(&base) = operands.first() {
                let target = resolve_analyzed_target(
                    site_loc,
                    Addr(u16::from(base)),
                    LabelType::ZeroPagePointer,
                    OffsetAddressing::ZeroPage,
                    state,
                );
                update_usage(usage_map, &target, xref);
            }
        }
    }
}

/// Promotes `Branch`, `Jump`, and `Subroutine` targets to [`LabelType::Return`] when the target
/// is an internal [`BlockType::Code`] byte containing `RTS` (`$60`) or `RTI` (`$40`).
fn promote_return_labels(state: &AppState, usage_map: &mut BTreeMap<Location, UsageData>) {
    let data = &state.raw_data;

    for (loc, usage) in usage_map.iter_mut() {
        if !matches!(
            usage.label_type,
            LabelType::Branch | LabelType::Jump | LabelType::Subroutine
        ) {
            continue;
        }
        let Location::Offset(offset) = *loc else {
            continue;
        };
        if state
            .block_types
            .get(offset)
            .copied()
            .unwrap_or(BlockType::Code)
            != BlockType::Code
        {
            continue;
        }

        if offset < data.len() && matches!(data[offset], 0x60 | 0x40) {
            usage.label_type = LabelType::Return;
        }
    }
}

/// Appends `xref` to `target` in `map` and retains the first [`LabelType`].
fn update_usage(map: &mut BTreeMap<Location, UsageData>, target: &AnalyzedTarget, xref: XRef) {
    if let AnalyzedTarget::Location(loc, priority) = *target {
        let stored_xref = if matches!(loc, Location::PreLabel(_)) {
            XRef {
                from: xref.from,
                from_offset: xref.from_offset,
                kind: XRefKind::Offset,
            }
        } else {
            xref
        };
        map.entry(loc)
            .and_modify(|usage| {
                usage.xrefs.push(stored_xref);
            })
            .or_insert_with(|| UsageData {
                xrefs: vec![stored_xref],
                label_type: priority,
            });
    }
}

/// Traces reachable code segments starting from byte `start_offset` using breadth-first search
/// and returns their byte-offset ranges in `state.raw_data`.
///
/// Halts linear fallthrough at [`AddressRegion`](crate::state::AddressRegion) boundaries, skips
/// `NonAddressable` spans, and resolves branch/jump/call targets via [`AddressMap::resolve_target`](crate::state::AddressMap::resolve_target).
#[must_use]
pub fn flow_analyze_from_offset(state: &AppState, start_offset: usize) -> Vec<Range<usize>> {
    let mut visited = HashSet::new();
    let mut queue = VecDeque::new();
    let mut ranges = Vec::new();

    let data_len = state.raw_data.len();
    if start_offset >= data_len || state.address_map.offset_to_addr(start_offset).is_none() {
        return ranges;
    }

    let resolve_branch_offset = |from_pc: usize, target_addr: Addr| -> Option<usize> {
        let pinned_space = state
            .annotations
            .get(Location::Offset(from_pc))
            .and_then(|e| e.target_region);
        match state
            .address_map
            .resolve_target(Some(from_pc), target_addr, pinned_space, data_len)
        {
            ResolutionTarget::Location(Location::Offset(off))
                if off < data_len && state.address_map.offset_to_addr(off).is_some() =>
            {
                Some(off)
            }
            _ => None,
        }
    };

    queue.push_back(start_offset);

    while let Some(mut pc) = queue.pop_front() {
        if visited.contains(&pc) || pc >= data_len || state.address_map.offset_to_addr(pc).is_none()
        {
            continue;
        }

        let span_end = state.address_map.span_end_at(pc, data_len);
        let segment_start = pc;

        loop {
            if pc >= span_end || visited.contains(&pc) {
                if pc > segment_start {
                    ranges.push(segment_start..pc);
                }
                break;
            }

            let opcode_byte = state.raw_data[pc];
            let Some(op) = state.disassembler.opcodes[opcode_byte as usize].as_ref() else {
                if pc > segment_start {
                    ranges.push(segment_start..pc);
                }
                break;
            };

            if (op.illegal && !state.settings.use_illegal_opcodes)
                || pc + op.size as usize > span_end
            {
                if pc > segment_start {
                    ranges.push(segment_start..pc);
                }
                break;
            }

            visited.insert(pc);
            let next_pc = pc + op.size as usize;

            match op.mnemonic {
                "JMP" => {
                    if op.mode == AddressingMode::Absolute && op.size == 3 {
                        let lo = state.raw_data[pc + 1];
                        let hi = state.raw_data[pc + 2];
                        let target_addr = Addr(u16::from(hi) << 8 | u16::from(lo));
                        if let Some(target_offset) = resolve_branch_offset(pc, target_addr) {
                            queue.push_back(target_offset);
                        }
                    }
                    if next_pc > segment_start {
                        ranges.push(segment_start..next_pc);
                    }
                    break;
                }
                "RTS" | "RTI" => {
                    if next_pc > segment_start {
                        ranges.push(segment_start..next_pc);
                    }
                    break;
                }
                "JSR" => {
                    if op.size == 3 {
                        let lo = state.raw_data[pc + 1];
                        let hi = state.raw_data[pc + 2];
                        let target_addr = Addr(u16::from(hi) << 8 | u16::from(lo));
                        if let Some(target_offset) = resolve_branch_offset(pc, target_addr) {
                            queue.push_back(target_offset);
                        }
                    }
                    pc = next_pc;
                }
                _ => {
                    if op.mode == AddressingMode::Relative {
                        let Some(current_addr) = state.address_map.offset_to_addr(pc) else {
                            if next_pc > segment_start {
                                ranges.push(segment_start..next_pc);
                            }
                            break;
                        };
                        let rel_offset = state.raw_data[pc + 1] as i8;
                        let target_addr =
                            Addr((current_addr.0.wrapping_add(2)).wrapping_add(rel_offset as u16));
                        if let Some(target_offset) = resolve_branch_offset(pc, target_addr) {
                            queue.push_back(target_offset);
                        }
                    }
                    pc = next_pc;
                }
            }
        }
    }

    ranges
}

/// Traces reachable code segments from `start` using breadth-first search and returns their
/// byte-offset ranges in `state.raw_data`.
///
/// Resolves `start` unambiguously across Base Space and non-`disallow_inward` regions; returns an
/// empty vector if `start` is external or matches multiple overlapping regions.
#[must_use]
pub fn flow_analyze(state: &AppState, start: Addr) -> Vec<Range<usize>> {
    let candidates = state
        .address_map
        .candidates_for_addr(start, state.raw_data.len());
    match candidates.as_slice() {
        &[candidate] => flow_analyze_from_offset(state, candidate.offset),
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{
        AppState, BlockType, OffsetRadix, RegionId, SymbolicOffset, SymbolicOffsetBase,
    };

    fn loc(state: &AppState, addr: u16) -> Location {
        state.addr_to_location_fallback(Addr(addr))
    }

    fn sym_loc(state: &AppState, base: u16, offset: i16, radix: OffsetRadix) -> SymbolicOffset {
        SymbolicOffset {
            base: SymbolicOffsetBase::Location(loc(state, base)),
            offset,
            radix,
        }
    }

    #[test]
    fn test_analyze_simple() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        // JMP $1005 (4C 05 10)
        // JSR $1008 (20 08 10)
        // NOP (EA)
        // LDA $1000 (AD 00 10)
        let data = vec![0x4C, 0x05, 0x10, 0x20, 0x08, 0x10, 0xEA, 0xAD, 0x00, 0x10];
        state.raw_data = data;
        state.block_types = vec![BlockType::Code; state.raw_data.len()];

        let result = analyze(&state);
        let labels = result.labels;

        // $1005 is JMP target -> j_1005
        assert_eq!(
            labels
                .get(&loc(&state, 0x1005))
                .and_then(|v| v.first())
                .map(|l| l.name.as_str()),
            Some("j_1005")
        );
        // $1008 is JSR target -> s_1008
        assert_eq!(
            labels
                .get(&loc(&state, 0x1008))
                .and_then(|v| v.first())
                .map(|l| l.name.as_str()),
            Some("s_1008")
        );
        // $1000 is accessed via LDA (Absolute) -> a_1000
        assert_eq!(
            labels
                .get(&loc(&state, 0x1000))
                .and_then(|v| v.first())
                .map(|l| l.name.as_str()),
            Some("a_1000")
        );
    }

    #[test]
    fn test_priority_override() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        // JMP $2000 (4C 00 20) -> j_2000 -> external
        // JSR $2000 (20 00 20) -> s_2000 -> external
        // External control-flow targets resolve to LabelType::ExternalJump (`e_2000`).
        let data = vec![0x4C, 0x00, 0x20, 0x20, 0x00, 0x20];
        state.raw_data = data;
        state.block_types = vec![BlockType::Code; state.raw_data.len()];

        let result = analyze(&state);
        let labels = result.labels;
        // Changed expectations: explicit ExternalJump type logic
        assert_eq!(
            labels
                .get(&loc(&state, 0x2000))
                .and_then(|v| v.first())
                .map(|l| l.name.as_str()),
            Some("e_2000")
        );
    }

    #[test]
    fn test_access_types_zp() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        // LDA $10 (ZP) -> A5 10
        let data = vec![0xA5, 0x10];
        state.raw_data = data;
        state.block_types = vec![BlockType::Code; 2];

        let result = analyze(&state);
        let labels = result.labels;
        // ZP access -> ZeroPageAbsoluteAddress -> zpa_10
        assert_eq!(
            labels
                .get(&loc(&state, 0x0010))
                .and_then(|v| v.first())
                .map(|l| l.name.as_str()),
            Some("zpa_10")
        );
    }

    #[test]
    fn test_zp_field() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        // LDA $50, X (B5 50) -> Field usage, ZP address
        let data = vec![0xB5, 0x50];
        state.raw_data = data;
        state.block_types = vec![BlockType::Code; 2];

        let result = analyze(&state);
        let labels = result.labels;
        // Field usage in ZP -> zpf_50
        assert_eq!(
            labels
                .get(&loc(&state, 0x0050))
                .and_then(|v| v.first())
                .map(|l| l.name.as_str()),
            Some("zpf_50")
        );
    }

    #[test]
    fn test_external() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        // JMP $0010 (External, out of range [1000..1003])
        let data = vec![0x4C, 0x10, 0x00];
        state.raw_data = data;
        state.block_types = vec![BlockType::Code; 3];

        let result = analyze(&state);
        let labels = result.labels;
        assert_eq!(
            labels
                .get(&loc(&state, 0x0010))
                .and_then(|v| v.first())
                .map(|l| l.name.as_str()),
            Some("e_0010")
        );
    }

    #[test]
    fn test_data_word_vs_address() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        // $1000: DataWord ($2000) -> 00 20
        // $1002: Address ($1000) -> 00 10 (Internal)
        let data = vec![0x00, 0x20, 0x00, 0x10];
        state.raw_data = data;
        state.block_types = vec![
            BlockType::DataWord,
            BlockType::DataWord,
            BlockType::Address,
            BlockType::Address,
        ];

        // Re-analyze reference counts and labels
        let result = analyze(&state);
        let labels = result.labels;

        assert_eq!(
            labels
                .get(&loc(&state, 0x1000))
                .and_then(|v| v.first())
                .map(|l| l.name.as_str()),
            Some("a_1000")
        );

        // And content of DataWord ($2000) should still be None (assuming it's external/ignored)
        assert_eq!(labels.get(&loc(&state, 0x2000)), None);
    }
    #[test]
    fn test_branch_offsets() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));

        // BNE instructions
        let data = vec![0xD0, 0x00, 0xD0, 0x7F, 0xD0, 0x80, 0xD0, 0xFF, 0xD0, 0xFE];
        state.raw_data = data;
        state.block_types = vec![BlockType::Code; state.raw_data.len()];

        let result = analyze(&state);
        let labels = result.labels;

        // Case 1: $1000 -> jump to $1002. Usage: b_1002 (Internal)
        assert_eq!(
            labels
                .get(&loc(&state, 0x1002))
                .and_then(|v| v.first())
                .map(|l| l.name.as_str()),
            Some("b_1002")
        );

        // Case 2: $1002 -> jump to $1083. Usage: e_1083 (External logic applies to Branch too now)
        assert_eq!(
            labels
                .get(&loc(&state, 0x1083))
                .and_then(|v| v.first())
                .map(|l| l.name.as_str()),
            Some("e_1083")
        );

        // Case 3: $1004 -> jump to $0F86. Usage: e_0F86
        assert_eq!(
            labels
                .get(&loc(&state, 0x0F86))
                .and_then(|v| v.first())
                .map(|l| l.name.as_str()),
            Some("e_0F86")
        );

        // Case 4: $1006 -> jump to $1007. Usage: b_1007
        assert_eq!(
            labels
                .get(&loc(&state, 0x1007))
                .and_then(|v| v.first())
                .map(|l| l.name.as_str()),
            Some("b_1007")
        );

        // Case 5: $1008 -> jump to $1008. Usage: b_1008
        assert_eq!(
            labels
                .get(&loc(&state, 0x1008))
                .and_then(|v| v.first())
                .map(|l| l.name.as_str()),
            Some("b_1008")
        );
    }

    #[test]
    fn test_new_pointer_field_types() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));

        // Indirect JMP (JMP ($1000)) -> 6C 00 10
        // LDA ($10, X) -> A1 10
        // LDA ($10), Y -> B1 10
        // LDA $1000, X -> BD 00 10
        // LDA $1000, Y -> B9 00 10
        // LDA $10, X -> B5 10
        let data = vec![
            0x6C, 0x00, 0x10, // JMP ($1000) -> Indirect -> p_1000
            0xA1, 0x10, // LDA ($10, X) -> Indirect X -> zpp_10
            0xB1, 0x20, // LDA ($20), Y -> Indirect Y -> zpp_20
            0xBD, 0x50, 0x10, // LDA $1050, X -> Absolute X -> f_1050
            0xB9, 0x60, 0x10, // LDA $1060, Y -> Absolute Y -> f_1060
            0xB5, 0x30, // LDA $30, X -> ZeroPage X -> zpf_30
        ];
        state.raw_data = data;
        state.block_types = vec![BlockType::Code; state.raw_data.len()];

        let result = analyze(&state);
        let labels = result.labels;

        // Indirect JMP -> p_1000
        assert_eq!(
            labels
                .get(&loc(&state, 0x1000))
                .and_then(|v| v.first())
                .map(|l| l.name.as_str()),
            Some("p_1000")
        );

        // Indirect X -> zpp_10
        assert_eq!(
            labels
                .get(&loc(&state, 0x0010))
                .and_then(|v| v.first())
                .map(|l| l.name.as_str()),
            Some("zpp_10")
        );

        // Indirect Y -> zpp_20
        assert_eq!(
            labels
                .get(&loc(&state, 0x0020))
                .and_then(|v| v.first())
                .map(|l| l.name.as_str()),
            Some("zpp_20")
        );

        // Absolute X -> f_1050
        assert_eq!(
            labels
                .get(&loc(&state, 0x1050))
                .and_then(|v| v.first())
                .map(|l| l.name.as_str()),
            Some("f_1050")
        );

        // Absolute Y -> f_1060
        assert_eq!(
            labels
                .get(&loc(&state, 0x1060))
                .and_then(|v| v.first())
                .map(|l| l.name.as_str()),
            Some("f_1060")
        );

        // ZeroPage X -> zpf_30
        assert_eq!(
            labels
                .get(&loc(&state, 0x0030))
                .and_then(|v| v.first())
                .map(|l| l.name.as_str()),
            Some("zpf_30")
        );
    }

    #[test]
    fn test_internal_label_priority() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));

        let data = vec![
            0xD0, 0x03, // 1000: BNE +3 -> 1005
            0x4C, 0x05, 0x10, // 1002: JMP $1005
            0x20, 0x05, 0x10, // 1005: JSR $1005
        ];

        state.raw_data = data;
        state.block_types = vec![BlockType::Code; state.raw_data.len()];

        let result = analyze(&state);
        let labels = result.labels;

        assert_eq!(
            labels
                .get(&loc(&state, 0x1005))
                .and_then(|v| v.first())
                .map(|l| l.name.as_str()),
            Some("b_1005")
        );
    }

    #[test]
    fn test_internal_label_first_wins() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));

        let data = vec![
            0xD0, 0x03, // 1000: BEQ $1005
            0x4C, 0x05, 0x10, // 1002: JMP $1005
            0xEA, // 1005: NOP (make it valid internal address)
        ];
        state.raw_data = data;
        state.block_types = vec![BlockType::Code; state.raw_data.len()];

        let result = analyze(&state);
        let labels = result.labels;

        assert_eq!(
            labels
                .get(&loc(&state, 0x1005))
                .and_then(|v| v.first())
                .map(|l| l.name.as_str()),
            Some("b_1005")
        );
    }

    #[test]
    fn test_external_label_still_prioritized() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        let len = 100;
        state.raw_data = vec![0; len];
        state.block_types = vec![BlockType::Code; len];

        let data = [
            0xAD, 0x00, 0xE0, // 1000: LDA $E000
            0x4C, 0x00, 0xE0, // 1003: JMP $E000
        ];
        for (i, b) in data.iter().enumerate() {
            state.raw_data[i] = *b;
        }

        let result = analyze(&state);
        let labels = result.labels;

        assert_eq!(
            labels
                .get(&loc(&state, 0xE000))
                .and_then(|v| v.first())
                .map(|l| l.name.as_str()),
            Some("a_E000")
        );
    }

    #[test]
    fn test_excluded_addresses() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        let data = vec![0x4C, 0x00, 0xE5];
        state.raw_data = data;
        state.block_types = vec![BlockType::Code; 3];

        state.excluded_addresses.insert(Addr(0xE500));

        let result = analyze(&state);
        let labels = result.labels;

        assert_eq!(labels.get(&loc(&state, 0xE500)), None);

        state.excluded_addresses.remove(&Addr(0xE500));
        let result = analyze(&state);
        let labels = result.labels;
        assert_eq!(
            labels
                .get(&loc(&state, 0xE500))
                .and_then(|v| v.first())
                .map(|l| l.name.as_str()),
            Some("e_E500")
        );
    }

    #[test]
    fn test_external_branch() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));

        let data = vec![0xD0, 0x7F];
        state.raw_data = data;
        state.block_types = vec![BlockType::Code; 2];

        let result = analyze(&state);
        let labels = result.labels;
        assert_eq!(
            labels
                .get(&loc(&state, 0x1081))
                .and_then(|v| v.first())
                .map(|l| l.name.as_str()),
            Some("e_1081")
        );
    }

    #[test]
    fn test_absolute_addressing_on_zp_formatting() {
        let mut app_state = AppState::new();
        app_state.raw_data = vec![0x8D, 0xA0, 0x00];
        app_state.set_origin(Addr(0x1000));
        app_state.block_types = vec![BlockType::Code; 3];
        app_state.disassembler.opcodes[0x8D] = Some(Opcode {
            mnemonic: "STA",
            mode: AddressingMode::Absolute,
            size: 3,
            cycles: 4,
            description: "Store Accumulator",
            illegal: false,
        });

        let result = analyze(&app_state);
        let labels_map = result.labels;
        let labels = labels_map
            .get(&loc(&app_state, 0x00A0))
            .expect("Should have a label at $00A0");
        let label = labels.first().expect("Label vector should not be empty");

        assert_eq!(label.name, "a_00A0");
    }

    #[test]
    fn test_field_formatting_on_zp() {
        let mut app_state = AppState::new();
        app_state.raw_data = vec![0x9D, 0xA0, 0x00];
        app_state.set_origin(Addr(0x1000));
        app_state.block_types = vec![BlockType::Code; 3];
        app_state.disassembler.opcodes[0x9D] = Some(Opcode {
            mnemonic: "STA",
            mode: AddressingMode::AbsoluteX,
            size: 3,
            cycles: 5,
            description: "Store Accumulator",
            illegal: false,
        });

        let result = analyze(&app_state);
        let labels_map = result.labels;
        let labels = labels_map
            .get(&loc(&app_state, 0x00A0))
            .expect("Should have a label at $00A0");
        let label = labels.first().expect("Label vector should not be empty");

        assert_eq!(
            label.label_type,
            LabelType::Field,
            "Should be Field type (Absolute Indexed)"
        );
        assert_eq!(label.name, "f_00A0");
    }

    #[test]
    fn test_external_pointer_first_wins() {
        let mut app_state = AppState::new();
        app_state.set_origin(Addr(0x1000));
        let data = vec![
            0x6C, 0xFB, 0x00, // JMP ($00FB)
            0xB1, 0xFB, // LDA ($FB), Y
        ];
        app_state.raw_data = data;
        app_state.block_types = vec![BlockType::Code; 5];

        app_state.disassembler.opcodes[0x6C] = Some(Opcode {
            mnemonic: "JMP",
            mode: AddressingMode::Indirect,
            size: 3,
            cycles: 5,
            description: "Jump Indirect",
            illegal: false,
        });
        app_state.disassembler.opcodes[0xB1] = Some(Opcode {
            mnemonic: "LDA",
            mode: AddressingMode::IndirectY,
            size: 2,
            cycles: 5,
            description: "Load Accumulator Indirect Y",
            illegal: false,
        });

        let result = analyze(&app_state);
        let labels_map = result.labels;
        let label_vec = labels_map
            .get(&loc(&app_state, 0x00FB))
            .expect("Should have a label at $00FB");

        assert_eq!(label_vec.len(), 1, "Should have ONE label for $00FB");
        assert_eq!(label_vec[0].name, "p_00FB");
        assert_eq!(label_vec[0].label_type, LabelType::Pointer);
    }

    #[test]
    fn test_hilo_analysis() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        let data = vec![0xC0, 0xD0, 0x00, 0x01];
        state.raw_data = data;
        state.block_types = vec![BlockType::HiLoAddress; 4];

        let result = analyze(&state);
        let labels = result.labels;

        assert_eq!(
            labels
                .get(&loc(&state, 0xC000))
                .and_then(|v| v.first())
                .map(|l| l.name.as_str()),
            Some("a_C000")
        );

        assert_eq!(
            labels
                .get(&loc(&state, 0xD001))
                .and_then(|v| v.first())
                .map(|l| l.name.as_str()),
            Some("a_D001")
        );
    }

    #[test]
    fn test_analyze_lohi_address_with_splitter() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        let data = vec![
            0x54, 0xA1, 0xDA, 0x19, 0x19, 0x19, // Block 1
            0x51, 0x9E, 0xD7, 0x19, 0x19, 0x19, // Block 2
        ];
        state.raw_data = data;
        state.block_types = vec![BlockType::LoHiAddress; 12];

        // Add splitter at $1006 (start of block 2)
        state.toggle_splitter(Addr(0x1006));

        let result = analyze(&state);
        let labels = result.labels;

        assert!(labels.contains_key(&loc(&state, 0x1954)));
        assert!(labels.contains_key(&loc(&state, 0x19A1)));
        assert!(labels.contains_key(&loc(&state, 0x19DA)));

        assert!(labels.contains_key(&loc(&state, 0x1951)));
        assert!(labels.contains_key(&loc(&state, 0x199E)));
        assert!(labels.contains_key(&loc(&state, 0x19D7)));

        assert!(!labels.contains_key(&loc(&state, 0x5154)));
    }

    // -----------------------------------------------------------------------
    // Tests for the `r_` Return label promotion
    // -----------------------------------------------------------------------

    #[test]
    fn test_branch_to_rts_becomes_return_label() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        let data = vec![0xF0, 0x00, 0x60];
        state.raw_data = data;
        state.block_types = vec![BlockType::Code; 3];

        let result = analyze(&state);
        assert_eq!(
            result
                .labels
                .get(&loc(&state, 0x1002))
                .and_then(|v| v.first())
                .map(|l| l.name.as_str()),
            Some("r_1002"),
            "Branch to RTS must get the r_ prefix"
        );
    }

    #[test]
    fn test_jmp_to_rts_becomes_return_label() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        let data = vec![0x4C, 0x03, 0x10, 0x60];
        state.raw_data = data;
        state.block_types = vec![BlockType::Code; 4];

        let result = analyze(&state);
        assert_eq!(
            result
                .labels
                .get(&loc(&state, 0x1003))
                .and_then(|v| v.first())
                .map(|l| l.name.as_str()),
            Some("r_1003"),
            "JMP to RTS must get the r_ prefix"
        );
    }

    #[test]
    fn test_jsr_to_rts_becomes_return_label() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        let data = vec![0x20, 0x03, 0x10, 0x60];
        state.raw_data = data;
        state.block_types = vec![BlockType::Code; 4];

        let result = analyze(&state);
        assert_eq!(
            result
                .labels
                .get(&loc(&state, 0x1003))
                .and_then(|v| v.first())
                .map(|l| l.name.as_str()),
            Some("r_1003"),
            "JSR to RTS must get the r_ prefix"
        );
    }

    #[test]
    fn test_branch_to_rti_becomes_return_label() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        let data = vec![0xD0, 0x00, 0x40];
        state.raw_data = data;
        state.block_types = vec![BlockType::Code; 3];

        let result = analyze(&state);
        assert_eq!(
            result
                .labels
                .get(&loc(&state, 0x1002))
                .and_then(|v| v.first())
                .map(|l| l.name.as_str()),
            Some("r_1002"),
            "Branch to RTI must get the r_ prefix"
        );
    }

    #[test]
    fn test_branch_to_nop_keeps_branch_label() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        let data = vec![0xF0, 0x00, 0xEA];
        state.raw_data = data;
        state.block_types = vec![BlockType::Code; 3];

        let result = analyze(&state);
        assert_eq!(
            result
                .labels
                .get(&loc(&state, 0x1002))
                .and_then(|v| v.first())
                .map(|l| l.name.as_str()),
            Some("b_1002"),
            "Branch to NOP must keep the b_ prefix"
        );
    }

    #[test]
    fn test_external_rts_target_stays_external_jump() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        let data = vec![0x4C, 0x00, 0x20];
        state.raw_data = data;
        state.block_types = vec![BlockType::Code; 3];

        let result = analyze(&state);
        assert_eq!(
            result
                .labels
                .get(&loc(&state, 0x2000))
                .and_then(|v| v.first())
                .map(|l| l.name.as_str()),
            Some("e_2000"),
            "External target must stay as e_ even if it happens to start with RTS"
        );
    }

    #[test]
    fn test_return_label_format() {
        assert_eq!(
            LabelType::Return.format_label(0xAACC),
            "r_AACC",
            "Return label outside ZP must use 4 hex digits"
        );
        assert_eq!(
            LabelType::Return.format_label(0x10),
            "r_10",
            "Return label in ZP must use 2 hex digits"
        );
    }

    #[test]
    fn test_analyze_typed_xrefs_read_write_rmw_call_jump() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        state.raw_data = vec![
            0xAD, 0x00, 0x20, // $1000
            0x8D, 0x00, 0x20, // $1003
            0xEE, 0x00, 0x20, // $1006
            0x20, 0x12, 0x10, // $1009
            0x4C, 0x12, 0x10, // $100C
            0xD0, 0x01, // $100F
            0xEA, // $1011
            0x60, // $1012
        ];
        state.block_types = vec![BlockType::Code; state.raw_data.len()];

        let result = analyze(&state);
        assert_eq!(
            result.cross_refs.get(&loc(&state, 0x2000)),
            Some(&vec![
                XRef::new_with_offset(Addr(0x1000), 0, XRefKind::Read),
                XRef::new_with_offset(Addr(0x1003), 3, XRefKind::Write),
                XRef::new_with_offset(Addr(0x1006), 6, XRefKind::ReadModifyWrite),
            ])
        );
        assert_eq!(
            result.cross_refs.get(&loc(&state, 0x1012)),
            Some(&vec![
                XRef::new_with_offset(Addr(0x1009), 9, XRefKind::Call),
                XRef::new_with_offset(Addr(0x100C), 0x0C, XRefKind::Jump),
                XRef::new_with_offset(Addr(0x100F), 0x0F, XRefKind::Jump),
            ])
        );
    }

    #[test]
    fn test_analyze_typed_xrefs_illegal_opcodes_and_indirect_zp() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        state.settings.use_illegal_opcodes = true;
        state.raw_data = vec![
            0xB3, 0xFB, // $1000
            0x91, 0xFB, // $1002
            0x87, 0xFB, // $1004
            0x13, 0xFB, // $1006
            0x27, 0xFB, // $1008
            0x47, 0xFB, // $100A
            0x67, 0xFB, // $100C
            0xC7, 0xFB, // $100E
            0xE7, 0xFB, // $1010
        ];
        state.block_types = vec![BlockType::Code; state.raw_data.len()];

        let result = analyze(&state);
        assert_eq!(
            result.cross_refs.get(&loc(&state, 0x00FB)),
            Some(&vec![
                XRef::new_with_offset(Addr(0x1000), 0x00, XRefKind::Read),
                XRef::new_with_offset(Addr(0x1002), 0x02, XRefKind::Write),
                XRef::new_with_offset(Addr(0x1004), 0x04, XRefKind::Write),
                XRef::new_with_offset(Addr(0x1006), 0x06, XRefKind::ReadModifyWrite),
                XRef::new_with_offset(Addr(0x1008), 0x08, XRefKind::ReadModifyWrite),
                XRef::new_with_offset(Addr(0x100A), 0x0A, XRefKind::ReadModifyWrite),
                XRef::new_with_offset(Addr(0x100C), 0x0C, XRefKind::ReadModifyWrite),
                XRef::new_with_offset(Addr(0x100E), 0x0E, XRefKind::ReadModifyWrite),
                XRef::new_with_offset(Addr(0x1010), 0x10, XRefKind::ReadModifyWrite),
            ])
        );
    }

    #[test]
    fn test_analyze_typed_xrefs_immediate_low_high_byte_is_offset() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        state.raw_data = vec![0xA9, 0x34, 0xA0, 0x12];
        state.block_types = vec![BlockType::Code; 4];
        state.annotations.update(loc(&state, 0x1000), |e| {
            e.immediate_format = Some(ImmediateFormat::LowByte(Addr(0x1234)));
        });
        state.annotations.update(loc(&state, 0x1002), |e| {
            e.immediate_format = Some(ImmediateFormat::HighByte(Addr(0x1234)));
        });

        let result = analyze(&state);
        assert_eq!(
            result.cross_refs.get(&loc(&state, 0x1234)),
            Some(&vec![
                XRef::new_with_offset(Addr(0x1000), 0, XRefKind::Offset),
                XRef::new_with_offset(Addr(0x1002), 2, XRefKind::Offset),
            ])
        );
    }

    #[test]
    fn test_analyze_typed_xrefs_jmp_indirect_pointer_and_resolved_target() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        state.raw_data = vec![0x6C, 0x06, 0x10, 0xEA, 0xEA, 0xEA, 0x00, 0x20];
        state.block_types = vec![
            BlockType::Code,
            BlockType::Code,
            BlockType::Code,
            BlockType::Code,
            BlockType::Code,
            BlockType::Code,
            BlockType::Address,
            BlockType::Address,
        ];

        let result = analyze(&state);
        assert_eq!(
            result.cross_refs.get(&loc(&state, 0x1006)),
            Some(&vec![XRef::new_with_offset(
                Addr(0x1000),
                0,
                XRefKind::Jump
            )])
        );
        assert_eq!(
            result.cross_refs.get(&loc(&state, 0x2000)),
            Some(&vec![
                XRef::new_with_offset(Addr(0x1000), 0, XRefKind::Jump),
                XRef::new_with_offset(Addr(0x1006), 6, XRefKind::Offset),
            ])
        );
    }

    #[test]
    fn test_analyze_typed_xrefs_data_blocks_address_lohi_hilo() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        state.raw_data = vec![
            0x00, 0x30, // Address $3000
            0x01, 0x02, 0x30, 0x30, // LoHiAddress $3001, $3002
            0x30, 0x30, 0x03, 0x04, // HiLoAddress $3003, $3004
        ];
        state.block_types = vec![
            BlockType::Address,
            BlockType::Address,
            BlockType::LoHiAddress,
            BlockType::LoHiAddress,
            BlockType::LoHiAddress,
            BlockType::LoHiAddress,
            BlockType::HiLoAddress,
            BlockType::HiLoAddress,
            BlockType::HiLoAddress,
            BlockType::HiLoAddress,
        ];

        let result = analyze(&state);
        assert_eq!(
            result.cross_refs.get(&loc(&state, 0x3000)),
            Some(&vec![XRef::new_with_offset(
                Addr(0x1000),
                0,
                XRefKind::Offset
            )])
        );
        assert_eq!(
            result.cross_refs.get(&loc(&state, 0x3001)),
            Some(&vec![XRef::new_with_offset(
                Addr(0x1002),
                2,
                XRefKind::Offset
            )])
        );
        assert_eq!(
            result.cross_refs.get(&loc(&state, 0x3002)),
            Some(&vec![XRef::new_with_offset(
                Addr(0x1003),
                3,
                XRefKind::Offset
            )])
        );
        assert_eq!(
            result.cross_refs.get(&loc(&state, 0x3003)),
            Some(&vec![XRef::new_with_offset(
                Addr(0x1006),
                6,
                XRefKind::Offset
            )])
        );
        assert_eq!(
            result.cross_refs.get(&loc(&state, 0x3004)),
            Some(&vec![XRef::new_with_offset(
                Addr(0x1007),
                7,
                XRefKind::Offset
            )])
        );
    }

    #[test]
    fn test_analyze_typed_xrefs_sorted_and_deduplicated() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        state.raw_data = vec![0xAD, 0x00, 0x20, 0x8D, 0x00, 0x20];
        state.block_types = vec![BlockType::Code; 6];
        state.annotations.update(loc(&state, 0x1000), |e| {
            e.immediate_format = Some(ImmediateFormat::LowByte(Addr(0x2000)));
        });

        let result = analyze(&state);
        assert_eq!(
            result.cross_refs.get(&loc(&state, 0x2000)),
            Some(&vec![
                XRef::new_with_offset(Addr(0x1000), 0, XRefKind::Read),
                XRef::new_with_offset(Addr(0x1000), 0, XRefKind::Offset),
                XRef::new_with_offset(Addr(0x1003), 3, XRefKind::Write),
            ])
        );
    }

    #[test]
    fn test_flow_analyze_traces_calls_branches_and_stops_at_rts_or_illegal() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        // $1000..$1003: JSR $100A (20 0A 10)
        // $1003..$1005: BNE $1008 (D0 03)
        // $1005..$1008: JMP $100C (4C 0C 10)
        // $1008..$100A: LAX $10 (A7 10) -> illegal opcode, stops when disabled
        // $100A..$100B: NOP (EA)
        // $100B..$100C: RTS (60)
        // $100C..$100D: RTI (40)
        state.raw_data = vec![
            0x20, 0x0A, 0x10, // 0..3: JSR $100A
            0xD0, 0x03, // 3..5: BNE $1008
            0x4C, 0x0C, 0x10, // 5..8: JMP $100C
            0xA7, 0x10, // 8..10: LAX $10 (illegal)
            0xEA, // 10..11: NOP
            0x60, // 11..12: RTS
            0x40, // 12..13: RTI
        ];
        state.block_types = vec![BlockType::DataByte; state.raw_data.len()];
        state.settings.use_illegal_opcodes = false;

        let ranges = flow_analyze(&state, Addr(0x1000));
        // Expected traced code ranges:
        // - 0..8 (JSR, BNE, JMP)
        // - 10..12 (NOP, RTS at $100A)
        // - 8..8 (stopped immediately at illegal LAX when disabled -> not pushed)
        // - 12..13 (RTI at $100C)
        assert_eq!(ranges, vec![0..8, 10..12, 12..13]);

        // Enabling illegal opcodes allows $1008..$100A (LAX $10) to be traced as code
        state.settings.use_illegal_opcodes = true;
        let ranges_with_illegal = flow_analyze(&state, Addr(0x1000));
        assert_eq!(ranges_with_illegal, vec![0..8, 10..12, 8..10, 12..13]);
    }

    #[test]
    fn test_analyze_two_byte_brk_and_partial_blocks() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        state.raw_data = vec![0x00, 0xEA, 0x34, 0xAD, 0x00, 0x20];
        state.block_types = vec![
            BlockType::Code,
            BlockType::Code,
            BlockType::Address,
            BlockType::Code,
            BlockType::Code,
            BlockType::Code,
        ];
        state.settings.brk_single_byte = false;

        let result = analyze(&state);
        assert_eq!(
            result.cross_refs.get(&loc(&state, 0x2000)),
            Some(&vec![XRef::new_with_offset(
                Addr(0x1003),
                3,
                XRefKind::Read
            )])
        );
    }

    #[test]
    fn test_analyze_jmp_indirect_promotes_address_to_jump_without_duplicate() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        state.raw_data = vec![0x05, 0x10, 0x6C, 0x00, 0x10, 0xEA];
        state.block_types = vec![
            BlockType::Address,
            BlockType::Address,
            BlockType::Code,
            BlockType::Code,
            BlockType::Code,
            BlockType::Code,
        ];

        let result = analyze(&state);
        let labels_at_1005 = result
            .labels
            .get(&loc(&state, 0x1005))
            .expect("Target $1005 must have a label");
        assert_eq!(
            labels_at_1005.len(),
            1,
            "Target $1005 must not have duplicate Auto labels"
        );
        assert_eq!(labels_at_1005[0].name, "j_1005");
        assert_eq!(labels_at_1005[0].label_type, LabelType::Jump);
    }

    #[test]
    fn test_analyze_symbolic_offset_zp_pointer_reclaims_orphan_and_routes_xrefs() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        state.raw_data = vec![0xA9, 0x00, 0x85, 0xFB, 0x85, 0xFC, 0xB1, 0xFB, 0xE6, 0xFC];
        state.block_types = vec![BlockType::Code; state.raw_data.len()];

        let loc_fb = loc(&state, 0x00FB);
        let loc_fc = loc(&state, 0x00FC);
        let sym_fb = sym_loc(&state, 0x00FB, 1, OffsetRadix::Decimal);
        state.labels.insert(
            loc_fb,
            vec![Label {
                name: "zp_ptr".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::UserDefined,
            }],
        );
        state.annotations.update(loc_fc, |e| {
            e.address_offset = Some(sym_fb);
        });

        let result = analyze(&state);

        assert!(
            !result.labels.contains_key(&loc_fc),
            "Orphan auto-label zpa_FC at $00FC must be reclaimed"
        );
        assert!(
            !result.cross_refs.contains_key(&loc_fc),
            "$00FC must not retain separate cross-references"
        );
        assert_eq!(
            result.cross_refs.get(&loc_fb),
            Some(&vec![
                XRef::new_with_offset(Addr(0x1002), 2, XRefKind::Write),
                XRef::new_with_offset(Addr(0x1004), 4, XRefKind::Write),
                XRef::new_with_offset(Addr(0x1006), 6, XRefKind::Read),
                XRef::new_with_offset(Addr(0x1008), 8, XRefKind::ReadModifyWrite),
            ])
        );
    }

    #[test]
    fn test_analyze_symbolic_offset_all_four_sites_and_single_xref_per_split_pair() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        state.raw_data = vec![
            0x17, 0x10, // $1000..=$1001
            0xA9, 0x17, // $1002..=$1003
            0xA0, 0x10, // $1004..=$1005
            0x17, 0x17, 0x10, 0x10, // $1006..=$1009
            0x10, 0x17, // $100A..=$100B
            0xBD, 0x17, 0x10, // $100C..=$100E
            0x6C, 0x12, 0x10, // $100F..=$1011
            0x1A, 0x10, // $1012..=$1013
            0xEA, 0xEA, 0xEA, // $1014..=$1016
            0x60, // $1017
            0xEA, 0x60, // $1018..=$1019
            0xEA, // $101A
        ];
        state.block_types = vec![
            BlockType::Address,
            BlockType::Address, // $1000..=$1001
            BlockType::Code,
            BlockType::Code, // $1002..=$1003
            BlockType::Code,
            BlockType::Code, // $1004..=$1005
            BlockType::LoHiAddress,
            BlockType::LoHiAddress,
            BlockType::LoHiAddress,
            BlockType::LoHiAddress, // $1006..=$1009
            BlockType::HiLoAddress,
            BlockType::HiLoAddress, // $100A..=$100B
            BlockType::Code,
            BlockType::Code,
            BlockType::Code, // $100C..=$100E
            BlockType::Code,
            BlockType::Code,
            BlockType::Code, // $100F..=$1011
            BlockType::Address,
            BlockType::Address, // $1012..=$1013
            BlockType::Code,
            BlockType::Code,
            BlockType::Code, // $1014..=$1016
            BlockType::Code, // $1017
            BlockType::Code,
            BlockType::Code, // $1018..=$1019
            BlockType::Code, // $101A
        ];

        let rts_sym = sym_loc(&state, 0x1018, -1, OffsetRadix::Decimal);
        let sym_1014 = sym_loc(&state, 0x1014, -2, OffsetRadix::Decimal);
        state
            .annotations
            .update(loc(&state, 0x1000), |e| e.operand_offset = Some(rts_sym));
        state.annotations.update(loc(&state, 0x1002), |e| {
            e.immediate_format = Some(ImmediateFormat::LowByte(Addr(0x1017)));
            e.operand_offset = Some(rts_sym);
        });
        state.annotations.update(loc(&state, 0x1004), |e| {
            e.immediate_format = Some(ImmediateFormat::HighByte(Addr(0x1017)));
            e.operand_offset = Some(rts_sym);
        });
        state
            .annotations
            .update(loc(&state, 0x1006), |e| e.operand_offset = Some(rts_sym));
        state
            .annotations
            .update(loc(&state, 0x1009), |e| e.operand_offset = Some(rts_sym));
        state
            .annotations
            .update(loc(&state, 0x100A), |e| e.operand_offset = Some(rts_sym));
        state
            .annotations
            .update(loc(&state, 0x100C), |e| e.operand_offset = Some(rts_sym));
        state.annotations.update(loc(&state, 0x100F), |e| {
            e.operand_offset = Some(sym_1014);
        });

        let result = analyze(&state);

        assert!(!result.labels.contains_key(&loc(&state, 0x1017)));
        assert!(!result.cross_refs.contains_key(&loc(&state, 0x1017)));

        let refs_1018 = result
            .cross_refs
            .get(&loc(&state, 0x1018))
            .expect("$1018 must receive routed XRefs");
        assert_eq!(
            refs_1018,
            &vec![
                XRef::new_with_offset(Addr(0x1000), 0x00, XRefKind::Offset),
                XRef::new_with_offset(Addr(0x1002), 0x02, XRefKind::Offset),
                XRef::new_with_offset(Addr(0x1004), 0x04, XRefKind::Offset),
                XRef::new_with_offset(Addr(0x1006), 0x06, XRefKind::Offset),
                XRef::new_with_offset(Addr(0x1007), 0x07, XRefKind::Offset),
                XRef::new_with_offset(Addr(0x100A), 0x0A, XRefKind::Offset),
                XRef::new_with_offset(Addr(0x100C), 0x0C, XRefKind::Read),
            ]
        );
        assert!(
            !refs_1018
                .iter()
                .any(|r| matches!(r.from.0, 0x1008 | 0x1009 | 0x100B)),
            "Split tables must never emit duplicate second-half XRefs"
        );

        assert_eq!(
            result.cross_refs.get(&loc(&state, 0x1014)),
            Some(&vec![XRef::new_with_offset(
                Addr(0x100F),
                0x0F,
                XRefKind::Jump
            )])
        );
        assert_eq!(
            result
                .labels
                .get(&loc(&state, 0x101A))
                .expect("jump label at $101A should exist")[0]
                .name,
            "j_101A"
        );
        assert_eq!(
            result.cross_refs.get(&loc(&state, 0x101A)),
            Some(&vec![
                XRef::new_with_offset(Addr(0x100F), 0x0F, XRefKind::Jump),
                XRef::new_with_offset(Addr(0x1012), 0x12, XRefKind::Offset),
            ])
        );
    }

    #[test]
    fn test_analyze_label_type_normalization_only_when_symbolic_offset_active() {
        let mut state_no_offset = AppState::new();
        state_no_offset.set_origin(Addr(0x1000));
        state_no_offset.raw_data = vec![0x8D, 0xA0, 0x00, 0x9D, 0xA1, 0x00, 0x6C, 0xFB, 0x00];
        state_no_offset.block_types = vec![BlockType::Code; 9];

        let res_a = analyze(&state_no_offset);
        assert_eq!(
            res_a
                .labels
                .get(&loc(&state_no_offset, 0x00A0))
                .expect("label at $00A0 should exist")[0]
                .name,
            "a_00A0"
        );
        assert_eq!(
            res_a
                .labels
                .get(&loc(&state_no_offset, 0x00A1))
                .expect("label at $00A1 should exist")[0]
                .name,
            "f_00A1"
        );
        assert_eq!(
            res_a
                .labels
                .get(&loc(&state_no_offset, 0x00FB))
                .expect("label at $00FB should exist")[0]
                .name,
            "p_00FB"
        );

        let mut state_with_offset = AppState::new();
        state_with_offset.set_origin(Addr(0x1000));
        state_with_offset.raw_data = vec![
            0xBD, 0x00, 0x01, // $1000
            0xA9, 0x00, // $1003
            0xBD, 0xFF, 0x00, // $1005
            0xAD, 0xFD, 0x00, // $1008
            0x6C, 0xFC, 0x00, // $100B
        ];
        state_with_offset.block_types = vec![BlockType::Code; 14];

        let sym_ff = sym_loc(&state_with_offset, 0x00FF, 1, OffsetRadix::Decimal);
        let sym_fe = sym_loc(&state_with_offset, 0x00FE, 2, OffsetRadix::Decimal);
        let sym_100 = sym_loc(&state_with_offset, 0x0100, -1, OffsetRadix::Decimal);
        let sym_101 = sym_loc(&state_with_offset, 0x0101, -4, OffsetRadix::Decimal);
        let sym_102 = sym_loc(&state_with_offset, 0x0102, -6, OffsetRadix::Decimal);
        state_with_offset
            .annotations
            .update(loc(&state_with_offset, 0x1000), |e| {
                e.operand_offset = Some(sym_ff);
            });
        state_with_offset
            .annotations
            .update(loc(&state_with_offset, 0x1003), |e| {
                e.immediate_format = Some(ImmediateFormat::LowByte(Addr(0x0100)));
                e.operand_offset = Some(sym_fe);
            });
        state_with_offset
            .annotations
            .update(loc(&state_with_offset, 0x1005), |e| {
                e.operand_offset = Some(sym_100);
            });
        state_with_offset
            .annotations
            .update(loc(&state_with_offset, 0x1008), |e| {
                e.operand_offset = Some(sym_101);
            });
        state_with_offset
            .annotations
            .update(loc(&state_with_offset, 0x100B), |e| {
                e.operand_offset = Some(sym_102);
            });

        let res_b = analyze(&state_with_offset);
        assert_eq!(
            res_b
                .labels
                .get(&loc(&state_with_offset, 0x00FF))
                .expect("label at $00FF should exist")[0]
                .name,
            "zpf_FF"
        );
        assert_eq!(
            res_b
                .labels
                .get(&loc(&state_with_offset, 0x00FE))
                .expect("label at $00FE should exist")[0]
                .name,
            "zpp_FE"
        );
        assert_eq!(
            res_b
                .labels
                .get(&loc(&state_with_offset, 0x0100))
                .expect("label at $0100 should exist")[0]
                .name,
            "f_0100"
        );
        assert_eq!(
            res_b
                .labels
                .get(&loc(&state_with_offset, 0x0101))
                .expect("label at $0101 should exist")[0]
                .name,
            "a_0101"
        );
        assert_eq!(
            res_b
                .labels
                .get(&loc(&state_with_offset, 0x0102))
                .expect("label at $0102 should exist")[0]
                .name,
            "p_0102"
        );

        let mut state_zp_oob = AppState::new();
        state_zp_oob.set_origin(Addr(0x1000));
        state_zp_oob.raw_data = vec![
            0xB5, 0xFF, // $1000: LDA $FF,X
            0xA5, 0xFD, // $1002: LDA $FD
            0xB1, 0xFC, // $1004: LDA ($FC),Y
        ];
        state_zp_oob.block_types = vec![BlockType::Code; 6];
        let oob_100 = sym_loc(&state_zp_oob, 0x0100, -1, OffsetRadix::Decimal);
        let oob_101 = sym_loc(&state_zp_oob, 0x0101, -4, OffsetRadix::Decimal);
        let oob_102 = sym_loc(&state_zp_oob, 0x0102, -6, OffsetRadix::Decimal);
        state_zp_oob
            .annotations
            .update(loc(&state_zp_oob, 0x1000), |e| {
                e.operand_offset = Some(oob_100);
            });
        state_zp_oob
            .annotations
            .update(loc(&state_zp_oob, 0x1002), |e| {
                e.operand_offset = Some(oob_101);
            });
        state_zp_oob
            .annotations
            .update(loc(&state_zp_oob, 0x1004), |e| {
                e.operand_offset = Some(oob_102);
            });

        let res_c = analyze(&state_zp_oob);
        assert_eq!(
            res_c
                .labels
                .get(&loc(&state_zp_oob, 0x00FF))
                .expect("label at $00FF should exist")[0]
                .name,
            "zpf_FF"
        );
        assert_eq!(
            res_c
                .labels
                .get(&loc(&state_zp_oob, 0x00FD))
                .expect("label at $00FD should exist")[0]
                .name,
            "zpa_FD"
        );
        assert_eq!(
            res_c
                .labels
                .get(&loc(&state_zp_oob, 0x00FC))
                .expect("label at $00FC should exist")[0]
                .name,
            "zpp_FC"
        );
        assert!(!res_c.labels.contains_key(&loc(&state_zp_oob, 0x0100)));
        assert!(!res_c.labels.contains_key(&loc(&state_zp_oob, 0x0101)));
        assert!(!res_c.labels.contains_key(&loc(&state_zp_oob, 0x0102)));
    }

    #[test]
    fn test_analyze_adjacent_lohi_tables_partitioned_by_user_comment_route_xrefs_without_bogus_labels()
     {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        let mut raw_data = vec![
            0x17, 0x1B, 0x10, 0x10, // $1000..=$1003 Table 1
            0x1F, 0x23, 0x10, 0x10, // $1004..=$1007 Table 2
        ];
        raw_data.extend([0xEA; 0x17 - 0x08]); // $1008..=$1016
        raw_data.push(0x60); // $1017 preceding RTS
        raw_data.extend([0xEA, 0xEA, 0xEA, 0x60]); // $1018..=$101B (`sub_a` at $1018, ends with RTS at $101B)
        raw_data.extend([0xEA, 0xEA, 0xEA, 0x60]); // $101C..=$101F (`sub_b` at $101C, ends with RTS at $101F)
        raw_data.extend([0xEA, 0xEA, 0xEA, 0x60]); // $1020..=$1023 (`sub_c` at $1020, ends with RTS at $1023)
        raw_data.extend([0xEA, 0xEA, 0xEA, 0x60]); // $1024..=$1027 (`sub_d` at $1024)
        assert_eq!(raw_data.len(), 0x28);

        let mut block_types = vec![BlockType::LoHiAddress; 8];
        block_types.extend([BlockType::Code; 0x20]);
        state.raw_data = raw_data;
        state.block_types = block_types;

        // Partition Table 1 and Table 2 SOLELY with a user line comment at $1004 (no splitter!).
        state.annotations.update(loc(&state, 0x1004), |e| {
            e.user_line_comment = Some("Stage 2 RTS dispatch vectors".to_string());
        });

        for (site, base) in [
            (0x1000, 0x1018),
            (0x1001, 0x101C),
            (0x1004, 0x1020),
            (0x1005, 0x1024),
        ] {
            let sym = sym_loc(&state, base, -1, OffsetRadix::Decimal);
            state.annotations.update(loc(&state, site), |e| {
                e.operand_offset = Some(sym);
            });
        }

        let res = analyze(&state);

        for (site, site_off, expected_base) in [
            (Addr(0x1000), 0usize, Addr(0x1018)),
            (Addr(0x1001), 1usize, Addr(0x101C)),
            (Addr(0x1004), 4usize, Addr(0x1020)),
            (Addr(0x1005), 5usize, Addr(0x1024)),
        ] {
            let expected_loc = loc(&state, expected_base.0);
            assert_eq!(
                res.cross_refs.get(&expected_loc),
                Some(&vec![XRef::new_with_offset(
                    site,
                    site_off,
                    XRefKind::Offset
                )]),
                "Expected exact XRef routing {site:?} -> {expected_base:?}"
            );
            assert!(
                res.labels.contains_key(&expected_loc),
                "Expected auto-label generated at {expected_base:?}"
            );
        }

        // Verify ZERO bogus auto-labels or XRefs anywhere else (neither at raw `-1` bytes nor at
        // mis-paired addresses `$1F17`, `$231B`, `$1010`).
        assert_eq!(
            res.labels.len(),
            4,
            "unexpected bogus labels: {:?}",
            res.labels
        );
        assert_eq!(
            res.cross_refs.len(),
            4,
            "unexpected bogus cross-refs: {:?}",
            res.cross_refs
        );
    }

    #[test]
    fn test_analyzer_breaks_at_region_boundaries_and_skips_non_addressable() {
        use crate::state::{AddressMap, AddressRegion, RegionKind};

        let mut state = AppState::new();
        // R1 [0, 4) @ $0334: NOP, NOP, partial JMP ($4C, $00) ending at R1.file_end - 1!
        // R2 [4, 8) @ $0400: $08 (completes $4C $00 $08 if not broken!), NOP, RTS
        // R3 [8, 12) NonAddressable: JSR $2000 (20 00 20), NOP -> must be skipped completely!
        state.raw_data = vec![
            0xEA, 0xEA, 0x4C, 0x00, // R1 [0, 4)
            0x08, 0xEA, 0x60, 0xEA, // R2 [4, 8)
            0x20, 0x00, 0x20, 0xEA, // R3 [8, 12) NonAddressable
        ];
        state.block_types = vec![BlockType::Code; state.raw_data.len()];
        state.address_map = AddressMap::try_new(
            Addr(0x0801),
            vec![
                AddressRegion {
                    id: RegionId(1),
                    file_start: 0,
                    file_end: 4,
                    kind: RegionKind::Relocated {
                        runtime_origin: Addr(0x0334),
                    },
                    name: None,
                    pre_label: None,
                    disallow_inward: false,
                    disallow_outward: false,
                },
                AddressRegion {
                    id: RegionId(2),
                    file_start: 4,
                    file_end: 8,
                    kind: RegionKind::Relocated {
                        runtime_origin: Addr(0x0400),
                    },
                    name: None,
                    pre_label: None,
                    disallow_inward: false,
                    disallow_outward: false,
                },
                AddressRegion {
                    id: RegionId(3),
                    file_start: 8,
                    file_end: 12,
                    kind: RegionKind::NonAddressable,
                    name: None,
                    pre_label: None,
                    disallow_inward: false,
                    disallow_outward: false,
                },
            ],
            state.raw_data.len(),
        )
        .expect("valid address map");

        let res = analyze(&state);
        assert!(
            !res.cross_refs
                .contains_key(&Location::external_base(Addr(0x0800))),
            "Partial JMP across R1/R2 boundary must not decode $0800"
        );
        assert!(
            !res.cross_refs
                .contains_key(&Location::external_base(Addr(0x2000))),
            "NonAddressable R3 JSR $2000 must be skipped completely"
        );

        // flow_analyze_from_offset must halt at R1.file_end (4) without consuming R2
        let flow = flow_analyze_from_offset(&state, 0);
        assert_eq!(flow, vec![0..2]);
        assert!(flow_analyze_from_offset(&state, 8).is_empty());
    }

    #[test]
    fn test_analyzer_brk_and_indirect_jmp_boundary_checks() {
        use crate::state::{AddressMap, AddressRegion, RegionKind};

        let mut state = AppState::new();
        // R1 [0, 7) @ $0334:
        //   0..3: JMP ($0339) -> pointer sits at offset 5..7 ($0339..=$033A)
        //   3..5: RTS ($60), NOP ($EA) -> $0337, $0338
        //   5..7: Address($0337) -> [0x37, 0x03]
        // R2 [7, 11) @ $0400:
        //   7..10: NOP, NOP, NOP
        //   10: BRK ($00) at R2.file_end - 1
        // Base [11, 14):
        //   11..14: JSR $2000 ($20 $00 $20)
        //   If BRK at 10 stayed 1 byte -> offset 11 decodes JSR $2000!
        //   If BRK at 10 consumed 2 bytes (10, 11) -> offset 12 is 0x00 (BRK), NOT JSR $2000!
        state.raw_data = vec![
            0x6C, 0x39, 0x03, // 0..3 ($0334): JMP ($0339)
            0x60, 0xEA, // 3..5 ($0337): RTS, NOP
            0x37, 0x03, // 5..7 ($0339): Address($0337)
            0xEA, 0xEA, 0xEA, 0x00, // 7..11 ($0400): 3x NOP, BRK at R2.file_end - 1
            0x20, 0x00, 0x20, // 11..14 (Base): JSR $2000
        ];
        state.block_types = vec![
            BlockType::Code,
            BlockType::Code,
            BlockType::Code,
            BlockType::Code,
            BlockType::Code,
            BlockType::Address,
            BlockType::Address,
            BlockType::Code,
            BlockType::Code,
            BlockType::Code,
            BlockType::Code,
            BlockType::Code,
            BlockType::Code,
            BlockType::Code,
        ];
        state.settings.brk_single_byte = false;
        state.address_map = AddressMap::try_new(
            Addr(0x0801),
            vec![
                AddressRegion {
                    id: RegionId(1),
                    file_start: 0,
                    file_end: 7,
                    kind: RegionKind::Relocated {
                        runtime_origin: Addr(0x0334),
                    },
                    name: None,
                    pre_label: None,
                    disallow_inward: false,
                    disallow_outward: false,
                },
                AddressRegion {
                    id: RegionId(2),
                    file_start: 7,
                    file_end: 11,
                    kind: RegionKind::Relocated {
                        runtime_origin: Addr(0x0400),
                    },
                    name: None,
                    pre_label: None,
                    disallow_inward: false,
                    disallow_outward: false,
                },
            ],
            state.raw_data.len(),
        )
        .expect("valid address map");

        let res = analyze(&state);
        // JMP ($0339) dereferenced inside R1 to $0337 (offset 3), promoting to Return (RTS) or Jump
        assert!(
            res.cross_refs.contains_key(&Location::Offset(5)),
            "Pointer at $0339 (offset 5) must receive XRef from JMP ($0339)"
        );
        assert!(
            res.cross_refs.contains_key(&Location::Offset(3)),
            "Dereferenced JMP target $0337 (offset 3) must receive XRef"
        );
        // BRK at R2.file_end - 1 (offset 10) must NOT consume offset 11, so JSR $2000 at 11 must decode!
        assert_eq!(
            res.cross_refs.get(&Location::external_base(Addr(0x2000))),
            Some(&vec![XRef::new_with_offset(
                Addr(0x080C),
                11,
                XRefKind::Call
            )])
        );
    }

    #[test]
    fn test_analyzer_pre_label_xref_separation_and_ambiguous_withholding() {
        use crate::state::{AddressMap, AddressRegion, RegionKind, TargetSpace};

        let mut state = AppState::new();
        // Base [0, 9) @ $0801:
        //   0..3 ($0801): LDA $080A,X (BD 0A 08) -> physical PreLabel of R1 ("stub_src")
        //   3..6 ($0804): JSR $0334 (20 34 03) -> ambiguous (R1 & R2) unless pinned
        //   6..9 ($0807): JSR $0334 (20 34 03) -> pinned to R1
        // R1 [9, 12) @ $0334: RTS, NOP, NOP
        // R2 [12, 15) @ $0334: RTS, NOP, NOP
        state.raw_data = vec![
            0xBD, 0x0A, 0x08, // 0..3 ($0801): LDA $080A,X
            0x20, 0x34, 0x03, // 3..6 ($0804): JSR $0334 (unpinned -> ambiguous)
            0x20, 0x34, 0x03, // 6..9 ($0807): JSR $0334 (pinned -> R1)
            0x60, 0xEA, 0xEA, // 9..12 ($0334): R1
            0x60, 0xEA, 0xEA, // 12..15 ($0334): R2
        ];
        state.block_types = vec![BlockType::Code; state.raw_data.len()];
        state.address_map = AddressMap::try_new(
            Addr(0x0801),
            vec![
                AddressRegion {
                    id: RegionId(1),
                    file_start: 9,
                    file_end: 12,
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
                    file_start: 12,
                    file_end: 15,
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

        // Pin offset 6 to R1
        state.annotations.update(Location::Offset(6), |e| {
            e.target_region = Some(TargetSpace::Region(RegionId(1)));
        });

        let res = analyze(&state);

        // PreLabel XRef recorded strictly in cross_refs[Location::PreLabel(R1)], never on Location::Offset(9)
        assert_eq!(
            res.cross_refs.get(&Location::PreLabel(RegionId(1))),
            Some(&vec![XRef::new_with_offset(
                Addr(0x0801),
                0,
                XRefKind::Offset
            )])
        );
        // Unpinned JSR at offset 3 produced zero XRefs; pinned JSR at offset 6 produced Call on R1
        assert_eq!(
            res.cross_refs.get(&Location::Offset(9)),
            Some(&vec![XRef::new_with_offset(
                Addr(0x0807),
                6,
                XRefKind::Call
            )])
        );
        assert!(
            !res.labels.contains_key(&Location::Offset(12))
                && !res.cross_refs.contains_key(&Location::Offset(12)),
            "Ambiguous JSR must not label or xref R2"
        );
    }

    #[test]
    fn test_analyzer_1541_disallow_outward_blocks_host_excludes_and_xrefs() {
        use crate::state::{AddressMap, AddressRegion, RegionKind};

        let mut state = AppState::new();
        // Base [0, 3) @ $17FF (so offset 1 has physical addr $1800!)
        // R3 [3, 9) @ $0500 (disallow_outward = true):
        //   3..6: LDA $1800 (AD 00 18) -> 1541 VIA1, must NOT link to Base $1800!
        //   6..9: JSR $FFD2 (20 D2 FF) -> isolated external, must bypass C64 excluded_addresses & system_labels!
        state.raw_data = vec![
            0xEA, 0xEA, 0xEA, // Base [0, 3) @ $17FF..=$1801
            0xAD, 0x00, 0x18, // R3 [3, 6) @ $0500: LDA $1800
            0x20, 0xD2, 0xFF, // R3 [6, 9) @ $0503: JSR $FFD2
        ];
        state.block_types = vec![BlockType::Code; state.raw_data.len()];
        state.address_map = AddressMap::try_new(
            Addr(0x17FF),
            vec![AddressRegion {
                id: RegionId(3),
                file_start: 3,
                file_end: 9,
                kind: RegionKind::Relocated {
                    runtime_origin: Addr(0x0500),
                },
                name: Some("drive_1541".to_string()),
                pre_label: None,
                disallow_inward: true,
                disallow_outward: true,
            }],
            state.raw_data.len(),
        )
        .expect("valid address map");
        state.excluded_addresses.insert(Addr(0xFFD2));
        state.system_labels.insert(
            Addr(0xFFD2),
            vec![Label {
                name: "CHROUT".to_string(),
                kind: LabelKind::System,
                label_type: LabelType::Predefined,
            }],
        );

        let res = analyze(&state);

        // Base offset 1 ($1800) must NOT receive XRefs from R3
        assert!(!res.cross_refs.contains_key(&Location::Offset(1)));
        // Isolated(R3) $1800 and $FFD2 receive isolated auto-labels and XRefs
        let iso_1800 = Location::external_isolated(Addr(0x1800), RegionId(3));
        let iso_ffd2 = Location::external_isolated(Addr(0xFFD2), RegionId(3));
        assert_eq!(
            res.cross_refs.get(&iso_1800),
            Some(&vec![XRef::new_with_offset(
                Addr(0x0500),
                3,
                XRefKind::Read
            )])
        );
        assert_eq!(
            res.cross_refs.get(&iso_ffd2),
            Some(&vec![XRef::new_with_offset(
                Addr(0x0503),
                6,
                XRefKind::Call
            )])
        );
        assert!(
            res.labels
                .get(&iso_ffd2)
                .is_some_and(|v| v[0].kind == LabelKind::Auto && v[0].name != "CHROUT"),
            "Isolated $FFD2 must ignore host C64 system_labels & excluded_addresses"
        );
    }

    #[test]
    fn test_analyzer_global_auto_label_collision_disambiguation() {
        use crate::state::{AddressMap, AddressRegion, RegionKind};

        let mut state = AppState::new();
        // Base [0, 3) @ $0801: NOP, NOP, NOP with User label "s_0340_r1" at offset 0!
        // R1 [3, 16) @ $0334: JSR $0340 (at offset 3, target offset 15 = $0340)
        // R2 [16, 29) @ $0334: JSR $0340 (at offset 16, target offset 28 = $0340)
        state.raw_data = vec![0xEA; 29];
        // R1: offset 3..6 = JSR $0340 (20 40 03), offset 15 = NOP (EA)
        state.raw_data[3] = 0x20;
        state.raw_data[4] = 0x40;
        state.raw_data[5] = 0x03;
        // R2: offset 16..19 = JSR $0340 (20 40 03), offset 28 = NOP (EA)
        state.raw_data[16] = 0x20;
        state.raw_data[17] = 0x40;
        state.raw_data[18] = 0x03;

        state.block_types = vec![BlockType::Code; state.raw_data.len()];
        state.address_map = AddressMap::try_new(
            Addr(0x0801),
            vec![
                AddressRegion {
                    id: RegionId(1),
                    file_start: 3,
                    file_end: 16,
                    kind: RegionKind::Relocated {
                        runtime_origin: Addr(0x0334),
                    },
                    name: Some("R1".to_string()),
                    pre_label: None,
                    disallow_inward: false,
                    disallow_outward: false,
                },
                AddressRegion {
                    id: RegionId(2),
                    file_start: 16,
                    file_end: 29,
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

        // Pre-seed User label "s_0340_r1" in Base Space to force tie-breaker on R1!
        state.labels.insert(
            Location::Offset(0),
            vec![Label {
                name: "s_0340_r1".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::UserDefined,
            }],
        );

        let res = analyze(&state);
        let r1_name = &res.labels.get(&Location::Offset(15)).expect("R1 target")[0].name;
        let r2_name = &res.labels.get(&Location::Offset(28)).expect("R2 target")[0].name;

        assert_ne!(r1_name, "s_0340_r1", "Must skip name taken by User label");
        assert_eq!(
            r1_name, "s_0340_r1_2",
            "Expected tie-broken R1 auto-label, got {r1_name}"
        );
        assert_eq!(
            r2_name, "s_0340_r2",
            "Expected _r2 disambiguated auto-label, got {r2_name}"
        );

        // Verify 100% global uniqueness across all emitted label names
        let mut all_names = HashSet::new();
        for label in res.labels.values().flatten() {
            assert!(
                all_names.insert(label.name.clone()),
                "Duplicate global label name emitted: {}",
                label.name
            );
        }
    }

    #[test]
    fn test_flow_analyze_from_offset_halting_and_region_tracing() {
        use crate::state::{AddressMap, AddressRegion, RegionKind, TargetSpace};

        let mut state = AppState::new();
        // Base [0, 4) @ $0801: JSR $0334 (pinned to R1), NOP (falls into R1 boundary -> halts!)
        // R1 [4, 10) @ $0334: BNE $0338 (D0 02), NOP, NOP, RTS (60), NOP
        // R2 [10, 14) @ $0334: RTS, NOP, NOP, NOP
        state.raw_data = vec![
            0x20, 0x34, 0x03, 0xEA, // Base [0, 4)
            0xD0, 0x02, 0xEA, 0xEA, 0x60, 0xEA, // R1 [4, 10)
            0x60, 0xEA, 0xEA, 0xEA, // R2 [10, 14)
        ];
        state.block_types = vec![BlockType::DataByte; state.raw_data.len()];
        state.address_map = AddressMap::try_new(
            Addr(0x0801),
            vec![
                AddressRegion {
                    id: RegionId(1),
                    file_start: 4,
                    file_end: 10,
                    kind: RegionKind::Relocated {
                        runtime_origin: Addr(0x0334),
                    },
                    name: None,
                    pre_label: None,
                    disallow_inward: false,
                    disallow_outward: false,
                },
                AddressRegion {
                    id: RegionId(2),
                    file_start: 10,
                    file_end: 14,
                    kind: RegionKind::Relocated {
                        runtime_origin: Addr(0x0334),
                    },
                    name: None,
                    pre_label: None,
                    disallow_inward: false,
                    disallow_outward: false,
                },
            ],
            state.raw_data.len(),
        )
        .expect("valid address map");
        state.annotations.update(Location::Offset(0), |e| {
            e.target_region = Some(TargetSpace::Region(RegionId(1)));
        });

        // Tracing from Base offset 0 follows JSR into R1 [4..9] and internal branch [8..9],
        // halting Base linear fallthrough cleanly at offset 4!
        let ranges = flow_analyze_from_offset(&state, 0);
        assert_eq!(ranges, vec![0..4, 4..9]);

        // flow_analyze(state, Addr(0x0334)) is ambiguous across R1/R2 and must return empty
        assert!(flow_analyze(&state, Addr(0x0334)).is_empty());
    }

    #[test]
    fn test_auto_pre_label_generated_only_when_referenced_and_deduped() {
        use crate::state::{AddressMap, AddressRegion, ImmediateFormat, RegionKind};

        let mut state = AppState::new();
        // Base [0, 9) @ $0801:
        //   0..3 ($0801): LDA $080A,X (BD 0A 08) -> R1 physical start ($080A)
        //   3..5 ($0804): LDA #$0D (A9 0D) with LowByte($080D) -> R2 physical start ($080D)
        //   5..9 ($0806): NOPs + RTS
        // R1 [9, 12)  @ $0334 (phys $080A): pre_label = None (referenced by LDA ,X -> f_080A)
        // R2 [12, 15) @ $0400 (phys $080D): pre_label = None (referenced by LowByte -> p_080D)
        // R3 [15, 18) @ $0500 (phys $0810): pre_label = None (unreferenced -> no auto pre-label)
        state.raw_data = vec![
            0xBD, 0x0A, 0x08, // 0..3 ($0801): LDA $080A,X
            0xA9, 0x0D, // 3..5 ($0804): LDA #$0D
            0xEA, 0xEA, 0xEA, 0x60, // 5..9 ($0806): NOPs + RTS
            0x60, 0xEA, 0xEA, // 9..12: R1
            0x60, 0xEA, 0xEA, // 12..15: R2
            0x60, 0xEA, 0xEA, // 15..18: R3
        ];
        state.block_types = vec![BlockType::Code; state.raw_data.len()];
        state.address_map = AddressMap::try_new(
            Addr(0x0801),
            vec![
                AddressRegion {
                    id: RegionId(1),
                    file_start: 9,
                    file_end: 12,
                    kind: RegionKind::Relocated {
                        runtime_origin: Addr(0x0334),
                    },
                    name: None,
                    pre_label: None,
                    disallow_inward: false,
                    disallow_outward: false,
                },
                AddressRegion {
                    id: RegionId(2),
                    file_start: 12,
                    file_end: 15,
                    kind: RegionKind::Relocated {
                        runtime_origin: Addr(0x0400),
                    },
                    name: None,
                    pre_label: None,
                    disallow_inward: false,
                    disallow_outward: false,
                },
                AddressRegion {
                    id: RegionId(3),
                    file_start: 15,
                    file_end: 18,
                    kind: RegionKind::Relocated {
                        runtime_origin: Addr(0x0500),
                    },
                    name: None,
                    pre_label: None,
                    disallow_inward: false,
                    disallow_outward: false,
                },
            ],
            state.raw_data.len(),
        )
        .expect("valid address map");

        state.annotations.update(Location::Offset(3), |e| {
            e.immediate_format = Some(ImmediateFormat::LowByte(Addr(0x080D)));
        });

        let result = analyze(&state);
        assert_eq!(
            result
                .labels
                .get(&Location::PreLabel(RegionId(1)))
                .and_then(|ls| ls.first())
                .map(|l| (l.name.as_str(), &l.kind, l.label_type)),
            Some(("f_080A", &LabelKind::Auto, LabelType::Field)),
            "indexed read at $0801 should give R1 auto pre-label f_080A"
        );
        assert_eq!(
            result
                .labels
                .get(&Location::PreLabel(RegionId(2)))
                .and_then(|ls| ls.first())
                .map(|l| (l.name.as_str(), &l.kind, l.label_type)),
            Some(("p_080D", &LabelKind::Auto, LabelType::Pointer)),
            "immediate low-byte reference at $0804 should give R2 auto pre-label p_080D"
        );
        assert!(
            !result.labels.contains_key(&Location::PreLabel(RegionId(3))),
            "Unreferenced relocated region must not get an auto PreLabel"
        );
        assert_eq!(
            result.cross_refs.get(&Location::PreLabel(RegionId(1))),
            Some(&vec![XRef::new_with_offset(
                Addr(0x0801),
                0,
                XRefKind::Offset
            )]),
            "R1 should record incoming xref from $0801"
        );
        assert_eq!(
            result.cross_refs.get(&Location::PreLabel(RegionId(2))),
            Some(&vec![XRef::new_with_offset(
                Addr(0x0804),
                3,
                XRefKind::Offset
            )]),
            "R2 should record incoming xref from $0804"
        );
        assert!(
            !result
                .labels
                .contains_key(&Location::external_base(Addr(0x080A)))
                && !result
                    .cross_refs
                    .contains_key(&Location::external_base(Addr(0x080A))),
            "Referenced R1 physical start must not emit an external equate"
        );

        // Collision: a user label named `f_080A` forces R1's auto pre-label to `f_080A_r1_pre`.
        state.labels.insert(
            Location::Offset(5),
            vec![Label {
                name: "f_080A".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::UserDefined,
            }],
        );
        let collided = analyze(&state);
        assert_eq!(
            collided
                .labels
                .get(&Location::PreLabel(RegionId(1)))
                .and_then(|ls| ls.first())
                .map(|l| l.name.as_str()),
            Some("f_080A_r1_pre"),
            "name collision with user label f_080A should suffix R1 pre-label with _r1_pre"
        );
    }

    #[test]
    fn test_auto_pre_label_suppressed_when_physical_addr_excluded() {
        use crate::state::{AddressMap, AddressRegion, RegionKind};

        let mut state = AppState::new();
        // 0..3 ($0801): JMP $0805 (references physical start of R1)
        // 3    ($0804): RTS
        // 4..6 (R1, relocated @ $0334, physical start $0805): RTS, NOP
        state.raw_data = vec![0x4C, 0x05, 0x08, 0x60, 0x60, 0xEA];
        state.block_types = vec![BlockType::Code; state.raw_data.len()];
        state.address_map = AddressMap::try_new(
            Addr(0x0801),
            vec![AddressRegion {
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
            }],
            state.raw_data.len(),
        )
        .expect("valid address map");

        // 1. System excluded physical address ($0805) suppresses auto PreLabel but keeps CrossRef.
        state.excluded_addresses.insert(Addr(0x0805));
        let sys_excluded = analyze(&state);
        assert!(
            !sys_excluded
                .labels
                .contains_key(&Location::PreLabel(RegionId(1))),
            "system-excluded physical address $0805 must suppress auto PreLabel"
        );
        assert_eq!(
            sys_excluded
                .cross_refs
                .get(&Location::PreLabel(RegionId(1))),
            Some(&vec![XRef::new_with_offset(
                Addr(0x0801),
                0,
                XRefKind::Offset
            )]),
            "cross_refs[PreLabel(R1)] must still be recorded when physical addr is system-excluded"
        );

        // 2. User-excluded Location::PreLabel(R1) also suppresses auto PreLabel while preserving XRef.
        state.excluded_addresses.clear();
        state
            .user_excluded_addresses
            .insert(Location::PreLabel(RegionId(1)));
        let user_excluded = analyze(&state);
        assert!(
            !user_excluded
                .labels
                .contains_key(&Location::PreLabel(RegionId(1))),
            "user-excluded Location::PreLabel(R1) must suppress auto PreLabel"
        );
        assert_eq!(
            user_excluded
                .cross_refs
                .get(&Location::PreLabel(RegionId(1))),
            Some(&vec![XRef::new_with_offset(
                Addr(0x0801),
                0,
                XRefKind::Offset
            )]),
            "cross_refs[PreLabel(R1)] must still be recorded when PreLabel is user-excluded"
        );
    }
}
