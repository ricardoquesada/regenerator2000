//! Main disassembly loop and instruction decoding pipeline.
//!
//! This module drives the byte-by-byte traversal of `ctx.data` ([`disassemble_ctx`]).
//! It emits lexical scope delimiters, virtual block splitters ([`super::SPLITTER_MNEMONIC`]),
//! collapsed block summaries, code instructions ([`disassemble_code_instruction`]), and
//! formatted data directives.

use crate::cpu::Opcode;
use crate::disassembler::context::{DisassemblyContext, HandleArgs, format_cross_references};
use crate::disassembler::data_blocks;
use crate::disassembler::formatter::{FormatContext, Formatter, RegionSuccessor};
use crate::disassembler::handlers;
use crate::disassembler::symbols::{
    ScopeNameMap, SymbolicOutcome, arrow_target_address_for_opcode, compute_local_label_names,
    compute_scope_names, has_active_address_offset, label_name, referenced_address_for_opcode,
    resolve_line_label, resolve_pre_label_name, resolve_target_symbolic_outcome,
};
use crate::disassembler::{
    DisassembledChunk, Disassembler, DisassemblyLine, DisassemblyLineKind, SPLITTER_MNEMONIC,
};
use crate::state::{
    Addr, AddressRegion, BlockType, ImmediateFormat, Location, OffsetAddressing, RegionId,
    RegionKind,
};
use std::collections::BTreeMap;

/// Decodes one MOS 6502/6510 instruction starting at byte offset `args.pc`.
///
/// This function handles two-byte `BRK` instructions (`!settings.brk_single_byte`) and skips
/// undocumented opcodes when `!settings.use_illegal_opcodes`. Incomplete instructions or
/// instructions that cross a block boundary emit a `.byte` directive.
#[must_use]
pub fn disassemble_code_instruction(
    opcodes: &[Option<Opcode>; 256],
    ctx: &DisassemblyContext<'_>,
    args: HandleArgs,
) -> DisassembledChunk {
    let HandleArgs {
        pc,
        address,
        formatter,
        label_name,
        mut side_comment,
        line_comment,
        local_label_names,
        label_scope_names,
        current_scope_name,
        current_scope_vars,
        region_id,
    } = args;

    let data = ctx.data;
    let block_types = ctx.block_types;
    let labels = ctx.labels;
    let settings = ctx.settings;
    let span_end = ctx.address_map.span_end_at(pc, data.len());

    let Some(&opcode_byte) = data.get(pc) else {
        return DisassembledChunk {
            bytes_consumed: 0,
            lines: vec![],
        };
    };

    let opcode_opt = opcodes.get(opcode_byte as usize).and_then(|op| op.as_ref());

    if let Some(opcode) = opcode_opt
        && (!opcode.illegal || settings.use_illegal_opcodes)
    {
        if opcode.mnemonic == "BRK"
            && !settings.brk_single_byte
            && pc + 1 < span_end
            && block_types.get(pc + 1) == Some(&BlockType::Code)
            && let Some(&byte_val) = data.get(pc + 1)
        {
            if settings.patch_brk {
                let next_addr = address.wrapping_add(1);
                return DisassembledChunk {
                    bytes_consumed: 2,
                    lines: vec![
                        DisassemblyLine {
                            address,
                            bytes: vec![opcode_byte],
                            mnemonic: formatter.format_mnemonic(opcode.mnemonic),
                            operand: String::new(),
                            comment: side_comment,
                            line_comment,
                            label: label_name,
                            opcode: Some(opcode.clone()),
                            show_bytes: true,
                            target_address: None,
                            external_label_address: None,
                            is_collapsed: false,
                            kind: DisassemblyLineKind::Instruction,
                            file_offset: Some(pc),
                            region_id,
                        },
                        DisassemblyLine {
                            address: next_addr,
                            bytes: vec![byte_val],
                            mnemonic: formatter.byte_directive().to_string(),
                            operand: formatter.format_byte(byte_val),
                            comment: String::new(),
                            line_comment: None,
                            label: resolve_line_label(
                                Location::Offset(pc + 1),
                                local_label_names,
                                labels,
                                ctx.address_map,
                                ctx.annotations,
                                formatter,
                                settings,
                            ),
                            opcode: None,
                            show_bytes: true,
                            target_address: None,
                            external_label_address: None,
                            is_collapsed: false,
                            kind: DisassemblyLineKind::Instruction,
                            file_offset: Some(pc + 1),
                            region_id,
                        },
                    ],
                };
            }

            return DisassembledChunk {
                bytes_consumed: 2,
                lines: vec![DisassemblyLine {
                    address,
                    bytes: vec![opcode_byte, byte_val],
                    mnemonic: formatter.format_mnemonic(opcode.mnemonic),
                    operand: format!("#{}", formatter.format_byte(byte_val)),
                    comment: side_comment,
                    line_comment,
                    label: label_name,
                    opcode: Some(opcode.clone()),
                    show_bytes: true,
                    target_address: None,
                    external_label_address: None,
                    is_collapsed: false,
                    kind: DisassemblyLineKind::Instruction,
                    file_offset: Some(pc),
                    region_id,
                }],
            };
        }

        let end_pc = pc + usize::from(opcode.size);
        if end_pc <= span_end
            && let Some(inst_bytes) = data.get(pc..end_pc)
            && (pc + 1..end_pc).all(|i| block_types.get(i) == Some(&BlockType::Code))
        {
            let bytes = inst_bytes.to_vec();

            let site_loc = Location::Offset(pc);
            let target_addr_for_ref = referenced_address_for_opcode(opcode, &bytes, address)
                .or_else(|| {
                    ctx.annotations
                        .get(site_loc)
                        .and_then(|e| e.immediate_format)
                        .and_then(|fmt| match fmt {
                            ImmediateFormat::LowByte(t) | ImmediateFormat::HighByte(t) => Some(t),
                            _ => None,
                        })
                });
            let resolved_target = target_addr_for_ref.map(|target_addr| {
                let addressing = if opcode.mode.is_zero_page() {
                    OffsetAddressing::ZeroPage
                } else {
                    OffsetAddressing::Absolute
                };
                let resolution = ctx.resolve_target_for_site(site_loc, target_addr);
                let SymbolicOutcome {
                    effective_loc: eff_loc_opt,
                    sym,
                    is_ambiguous_without_override: is_ambiguous,
                    ..
                } = resolve_target_symbolic_outcome(
                    site_loc,
                    None,
                    &resolution,
                    target_addr,
                    addressing,
                    labels,
                    ctx.annotations,
                    ctx.address_map,
                    current_scope_vars,
                );
                if is_ambiguous {
                    if !side_comment.is_empty() {
                        side_comment.push_str("; ");
                    }
                    side_comment.push_str("ambiguous overlay");
                } else if let Some(target_comment) = eff_loc_opt
                    .and_then(|eff_loc| ctx.target_comment_at(eff_loc))
                    .or_else(|| sym.and_then(|s| ctx.target_comment_for_base(s.base)))
                {
                    if !side_comment.is_empty() {
                        side_comment.push_str("; ");
                    }
                    side_comment.push_str(target_comment);
                }
                resolution
            });

            let operands_slice = bytes.get(1..).unwrap_or(&[]);
            let fmt_ctx = FormatContext {
                opcode,
                operands: operands_slice,
                address,
                site_location: site_loc,
                address_map: ctx.address_map,
                data_len: ctx.data.len(),
                resolved_target,
                labels,
                settings,
                annotations: ctx.annotations,
                local_label_names,
                label_scope_names,
                current_scope_name,
                current_scope_vars,
                scope_separator: formatter.scope_resolution_separator(),
                local_prefix: formatter.local_label_prefix(),
                enums: ctx.enums,
                user_global_enums: ctx.user_global_enums,
                builtin_enums: ctx.builtin_enums,
            };
            let (mnemonic, operand_str) = formatter.format_instruction(&fmt_ctx);
            let target_address = arrow_target_address_for_opcode(opcode, &bytes, address);

            return DisassembledChunk {
                bytes_consumed: usize::from(opcode.size),
                lines: vec![DisassemblyLine {
                    address,
                    bytes,
                    mnemonic,
                    operand: operand_str,
                    comment: side_comment,
                    line_comment,
                    label: label_name,
                    opcode: Some(opcode.clone()),
                    show_bytes: true,
                    target_address,
                    external_label_address: None,
                    is_collapsed: false,
                    kind: DisassemblyLineKind::Instruction,
                    file_offset: Some(pc),
                    region_id,
                }],
            };
        }
    }

    let mut side_comment_final = "Invalid or partial instruction".to_string();
    if !side_comment.is_empty() {
        side_comment_final = format!("{side_comment}; {side_comment_final}");
    }
    DisassembledChunk {
        bytes_consumed: 1,
        lines: vec![DisassemblyLine {
            address,
            bytes: vec![opcode_byte],
            mnemonic: formatter.byte_directive().to_string(),
            operand: formatter.format_byte(opcode_byte),
            comment: side_comment_final,
            line_comment,
            label: label_name,
            opcode: None,
            show_bytes: true,
            target_address: None,
            external_label_address: None,
            is_collapsed: false,
            kind: DisassemblyLineKind::Instruction,
            file_offset: Some(pc),
            region_id,
        }],
    }
}

/// Appends a closing lexical scope line from `formatter` at `address`, if the formatter
/// emits one.
fn push_scope_end(
    lines: &mut Vec<DisassemblyLine>,
    formatter: &dyn Formatter,
    address: Addr,
    region_id: Option<RegionId>,
) {
    if let Some(pend) = formatter.format_scope_end() {
        let kind = if pend == "{" || pend == "}" {
            DisassemblyLineKind::ScopeDelimiter
        } else {
            DisassemblyLineKind::Instruction
        };
        lines.push(DisassemblyLine {
            address,
            bytes: vec![],
            mnemonic: pend,
            operand: String::new(),
            comment: String::new(),
            line_comment: None,
            label: None,
            opcode: None,
            show_bytes: false,
            target_address: None,
            external_label_address: None,
            is_collapsed: false,
            kind,
            file_offset: None,
            region_id,
        });
    }
}

/// Emits closing pseudo-PC or base-origin re-anchor directives when leaving `region` at `pc`.
fn push_region_end(
    lines: &mut Vec<DisassemblyLine>,
    ctx: &DisassemblyContext<'_>,
    formatter: &dyn Formatter,
    region: &AddressRegion,
    pc: usize,
    needs_base_reanchor: &mut bool,
) {
    match region.kind {
        RegionKind::Relocated { .. } => {
            let successor = if pc >= ctx.data.len() {
                RegionSuccessor::EndOfFile
            } else {
                match ctx.address_map.region_at_offset(pc) {
                    Some(next_r) => match next_r.kind {
                        RegionKind::Relocated { .. } => RegionSuccessor::Relocated,
                        RegionKind::NonAddressable => RegionSuccessor::NonAddressable,
                    },
                    None => RegionSuccessor::BaseSpace,
                }
            };
            let resume_phys = ctx.address_map.physical_addr(pc);
            let end_addr = region
                .offset_to_addr(pc.saturating_sub(1))
                .map_or(resume_phys, |a| a.wrapping_add(1));
            for directive in formatter.format_region_end(resume_phys, successor) {
                lines.push(DisassemblyLine {
                    address: end_addr,
                    bytes: Vec::new(),
                    mnemonic: directive.mnemonic,
                    operand: directive.operand,
                    comment: String::new(),
                    line_comment: None,
                    label: None,
                    opcode: None,
                    show_bytes: false,
                    target_address: None,
                    external_label_address: None,
                    is_collapsed: false,
                    kind: DisassemblyLineKind::RegionEnd(region.id),
                    file_offset: None,
                    region_id: Some(region.id),
                });
            }
            // When leaving a relocated region into `NonAddressable` or directly into another
            // `Relocated` region, `ca65` has not yet re-anchored its linker PC to `resume_phys`.
            // Track `needs_base_reanchor` so the next `PreLabel` or `BaseSpace` resumption emits
            // `format_resume_base_origin(phys)` first.
            *needs_base_reanchor = matches!(
                successor,
                RegionSuccessor::NonAddressable | RegionSuccessor::Relocated
            );
        }
        RegionKind::NonAddressable => {
            if pc < ctx.data.len() && ctx.address_map.region_at_offset(pc).is_none() {
                if *needs_base_reanchor {
                    let resume_phys = ctx.address_map.physical_addr(pc);
                    if let Some(directive) = formatter.format_resume_base_origin(resume_phys) {
                        lines.push(DisassemblyLine {
                            address: resume_phys,
                            bytes: Vec::new(),
                            mnemonic: directive.mnemonic,
                            operand: directive.operand,
                            comment: String::new(),
                            line_comment: None,
                            label: None,
                            opcode: None,
                            show_bytes: false,
                            target_address: None,
                            external_label_address: None,
                            is_collapsed: false,
                            kind: DisassemblyLineKind::RegionEnd(region.id),
                            file_offset: None,
                            region_id: Some(region.id),
                        });
                    }
                }
                *needs_base_reanchor = false;
            }
        }
    }
}

/// Emits an optional physical `PreLabel` row (and any preceding base-origin re-anchor directive
/// required by `ca65` after a `.reloc` exit) when entering `region` at `phys_start`.
fn push_pre_label(
    lines: &mut Vec<DisassemblyLine>,
    ctx: &DisassemblyContext<'_>,
    formatter: &dyn Formatter,
    region: &AddressRegion,
    phys_start: Addr,
    needs_base_reanchor: &mut bool,
) {
    let Some(pre_label) = resolve_pre_label_name(ctx.address_map, ctx.labels, region.id) else {
        return;
    };
    // If a prior relocated region left `needs_base_reanchor` set (because we transitioned
    // directly `Relocated -> Relocated` or `Relocated -> NonAddressable -> Relocated`), re-anchor
    // the physical storage PC BEFORE emitting `PreLabel` so copy-loop references resolve to
    // `phys_start` rather than the previous region's runtime origin.
    if *needs_base_reanchor && let Some(directive) = formatter.format_resume_base_origin(phys_start)
    {
        lines.push(DisassemblyLine {
            address: phys_start,
            bytes: Vec::new(),
            mnemonic: directive.mnemonic,
            operand: directive.operand,
            comment: String::new(),
            line_comment: None,
            label: None,
            opcode: None,
            show_bytes: false,
            target_address: None,
            external_label_address: None,
            is_collapsed: false,
            kind: DisassemblyLineKind::RegionStart(region.id),
            file_offset: None,
            region_id: Some(region.id),
        });
        *needs_base_reanchor = false;
    }
    let pre_comment = ctx
        .cross_refs
        .get(&Location::PreLabel(region.id))
        .filter(|refs| !refs.is_empty() && ctx.settings.max_xref_count > 0)
        .map(|refs| format_cross_references(refs, ctx.settings.max_xref_count))
        .unwrap_or_default();
    lines.push(DisassemblyLine {
        address: phys_start,
        bytes: Vec::new(),
        mnemonic: String::new(),
        operand: String::new(),
        comment: pre_comment,
        line_comment: None,
        label: Some(pre_label.to_string()),
        opcode: None,
        show_bytes: false,
        target_address: None,
        external_label_address: None,
        is_collapsed: false,
        kind: DisassemblyLineKind::PreLabel(region.id),
        file_offset: None,
        region_id: Some(region.id),
    });
}

/// Emits region banner, optional physical `PreLabel`, and opening pseudo-PC directive(s)
/// when entering `region` at `region.file_start`.
fn push_region_start(
    lines: &mut Vec<DisassemblyLine>,
    ctx: &DisassemblyContext<'_>,
    formatter: &dyn Formatter,
    region: &AddressRegion,
    needs_base_reanchor: &mut bool,
) {
    let cp = formatter.comment_prefix();
    let phys_start = ctx.address_map.physical_addr(region.file_start);
    let region_title = region
        .name
        .as_deref()
        .map(|n| n.replace(['\r', '\n'], " "))
        .filter(|n| !n.trim().is_empty())
        .map_or_else(
            || format!("Region #{}", region.id.0),
            |n| n.trim().to_string(),
        );

    match region.kind {
        RegionKind::Relocated { runtime_origin } => {
            let runtime_end = runtime_origin.wrapping_add(region.len().saturating_sub(1) as u16);
            let banner = format!(
                "{cp} === Region #{}: {region_title} (${:04X}..=${:04X}, File +${:04X}) ===",
                region.id.0, runtime_origin.0, runtime_end.0, region.file_start
            );
            lines.push(DisassemblyLine {
                address: runtime_origin,
                bytes: Vec::new(),
                mnemonic: banner,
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
                region_id: Some(region.id),
            });

            push_pre_label(
                lines,
                ctx,
                formatter,
                region,
                phys_start,
                needs_base_reanchor,
            );
            *needs_base_reanchor = false;

            for directive in formatter.format_region_start(runtime_origin) {
                lines.push(DisassemblyLine {
                    address: runtime_origin,
                    bytes: Vec::new(),
                    mnemonic: directive.mnemonic,
                    operand: directive.operand,
                    comment: String::new(),
                    line_comment: None,
                    label: None,
                    opcode: None,
                    show_bytes: false,
                    target_address: None,
                    external_label_address: None,
                    is_collapsed: false,
                    kind: DisassemblyLineKind::RegionStart(region.id),
                    file_offset: None,
                    region_id: Some(region.id),
                });
            }
        }
        RegionKind::NonAddressable => {
            let banner = format!(
                "{cp} === Region #{}: {region_title} [NonAddressable] (File +${:04X}..+${:04X}) ===",
                region.id.0, region.file_start, region.file_end
            );
            lines.push(DisassemblyLine {
                address: Addr::ZERO,
                bytes: Vec::new(),
                mnemonic: banner,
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
                region_id: Some(region.id),
            });

            push_pre_label(
                lines,
                ctx,
                formatter,
                region,
                phys_start,
                needs_base_reanchor,
            );
        }
    }
}

/// Disassembles `ctx.data` into a sequence of [`DisassemblyLine`] rows.
///
/// This function resolves address regions, lexical scopes, virtual splitters, collapsed block
/// ranges, instructions, and data blocks across the entire buffer.
#[must_use]
pub fn disassemble_ctx(
    opcodes: &[Option<Opcode>; 256],
    ctx: &DisassemblyContext<'_>,
) -> Vec<DisassemblyLine> {
    disassemble_range_ctx(opcodes, ctx, 0, ctx.data.len())
}

/// Disassembles byte offsets `start_offset..end_offset` of `ctx.data` into [`DisassemblyLine`] rows.
#[must_use]
pub fn disassemble_range_ctx(
    opcodes: &[Option<Opcode>; 256],
    ctx: &DisassemblyContext<'_>,
    start_offset: usize,
    end_offset: usize,
) -> Vec<DisassemblyLine> {
    let limit = end_offset.min(ctx.data.len());
    let mut pc = start_offset.min(limit);
    if pc >= limit {
        return Vec::new();
    }

    let formatter = Disassembler::formatter(ctx.settings.assembler);

    let mut lines = Vec::new();
    let mut current_scope_end_pc: Option<usize> = None;
    let mut current_scope_name: Option<String> = None;
    let mut current_scope_vars: Option<&BTreeMap<Addr, String>> = None;
    let mut active_region: Option<&AddressRegion> = None;
    let mut needs_base_reanchor = false;

    let supports_scopes = formatter.supports_scopes();
    let label_scope_names = if supports_scopes {
        compute_scope_names(ctx, formatter)
    } else {
        ScopeNameMap::default()
    };

    if supports_scopes
        && pc > 0
        && let Some((&scope_start, &scope_end)) = ctx.annotations.scopes().range(..=pc).next_back()
    {
        let span_end = ctx.address_map.span_end_at(scope_start, ctx.data.len());
        let clamped_scope_end = scope_end.min(span_end.saturating_sub(1));
        if pc > scope_start && pc <= clamped_scope_end {
            current_scope_end_pc = Some(clamped_scope_end);
            current_scope_vars = ctx.annotations.scope_vars(scope_start);
            let s_loc = Location::Offset(scope_start);
            if !has_active_address_offset(s_loc, ctx.labels, ctx.annotations, ctx.address_map) {
                current_scope_name =
                    label_name(s_loc, ctx.labels, ctx.address_map, formatter, ctx.settings);
            }
        }
    }

    let mut all_local_names: Option<BTreeMap<Location, String>> = None;
    if supports_scopes && !ctx.data.is_empty() {
        let mut locals = BTreeMap::new();
        for (&start_pc, &end_off) in ctx.annotations.scopes() {
            if start_pc >= limit
                || end_off < pc
                || ctx.address_map.offset_to_addr(start_pc).is_none()
            {
                continue;
            }
            let span_end = ctx.address_map.span_end_at(start_pc, ctx.data.len());
            let end_pc = end_off.min(span_end.saturating_sub(1));
            if start_pc <= end_pc {
                locals.extend(compute_local_label_names(
                    opcodes, ctx, start_pc, end_pc, formatter,
                ));
            }
        }
        if !locals.is_empty() {
            all_local_names = Some(locals);
        }
    }

    while pc < limit {
        // Close any lexical scope whose inclusive end byte has passed BEFORE closing/opening regions.
        if let Some(end) = current_scope_end_pc
            && pc > end
        {
            let end_addr = ctx
                .address_map
                .offset_to_addr(pc.saturating_sub(1))
                .map_or_else(|| ctx.address_map.physical_addr(pc), |a| a.wrapping_add(1));
            push_scope_end(&mut lines, formatter, end_addr, active_region.map(|r| r.id));
            current_scope_end_pc = None;
            current_scope_name = None;
            current_scope_vars = None;
        }

        if let Some(region) = active_region
            && pc >= region.file_end
        {
            if current_scope_end_pc.is_some() {
                let end_addr = region
                    .offset_to_addr(pc.saturating_sub(1))
                    .map_or_else(|| ctx.address_map.physical_addr(pc), |a| a.wrapping_add(1));
                push_scope_end(&mut lines, formatter, end_addr, Some(region.id));
                current_scope_end_pc = None;
                current_scope_name = None;
                current_scope_vars = None;
            }
            push_region_end(
                &mut lines,
                ctx,
                formatter,
                region,
                pc,
                &mut needs_base_reanchor,
            );
            active_region = None;
        }

        if active_region.is_none()
            && let Some(region) = ctx.address_map.region_at_offset(pc)
        {
            active_region = Some(region);
            if pc == region.file_start {
                push_region_start(&mut lines, ctx, formatter, region, &mut needs_base_reanchor);
            }
        }

        if let Some(region) = active_region
            && matches!(region.kind, RegionKind::NonAddressable)
        {
            // `NonAddressable` bytes never emit labels, scopes, cross-references, or pseudo-PC
            // directives; render them strictly as collapsed summaries or raw `.byte` chunks within
            // `[region.file_start, region.file_end)`.
            let region_end = region.file_end.min(limit);
            if let Some((_start, end)) = ctx.collapsed_blocks.iter().find(|(s, _)| *s == pc) {
                let clamped_end = (*end).min(region_end.saturating_sub(1)).max(pc);
                lines.push(DisassemblyLine {
                    address: Addr::ZERO,
                    bytes: vec![],
                    mnemonic: format!(
                        "{} Collapsed NonAddressable block (+${:04X}-+${:04X})",
                        formatter.comment_prefix(),
                        pc,
                        clamped_end
                    ),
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
                    file_offset: Some(pc),
                    region_id: Some(region.id),
                });
                pc = clamped_end + 1;
                continue;
            }

            let next_collapsed = ctx
                .collapsed_blocks
                .iter()
                .filter_map(|(s, _)| (*s > pc && *s < region_end).then_some(*s))
                .min()
                .unwrap_or(region_end);
            let max_chunk = ctx.settings.bytes_per_line.max(1);
            let max_end = (pc + max_chunk).min(next_collapsed);
            let comment_break = (pc + 1..max_end)
                .find(|&k| {
                    ctx.annotations.get(Location::Offset(k)).is_some_and(|e| {
                        e.user_line_comment.is_some() || e.user_side_comment.is_some()
                    })
                })
                .unwrap_or(max_end);
            let chunk_bytes = ctx.data.get(pc..comment_break).unwrap_or(&[]).to_vec();
            let operands: Vec<String> = chunk_bytes
                .iter()
                .map(|b| formatter.format_byte(*b))
                .collect();
            let consumed = chunk_bytes.len().max(1);
            let ann = ctx.annotations.get(Location::Offset(pc));
            let comment = ann
                .and_then(|e| e.user_side_comment.clone())
                .unwrap_or_default();
            let line_comment = ann.and_then(|e| e.user_line_comment.clone());
            lines.push(DisassemblyLine {
                address: Addr::ZERO,
                bytes: chunk_bytes,
                mnemonic: formatter.byte_directive().to_string(),
                operand: operands.join(", "),
                comment,
                line_comment,
                label: None,
                opcode: None,
                show_bytes: false,
                target_address: None,
                external_label_address: None,
                is_collapsed: false,
                kind: DisassemblyLineKind::Instruction,
                file_offset: Some(pc),
                region_id: Some(region.id),
            });
            pc += consumed;
            continue;
        }

        let region_id = active_region.map(|r| r.id);
        let address = ctx
            .address_map
            .offset_to_addr(pc)
            .unwrap_or_else(|| ctx.address_map.physical_addr(pc));

        // Emit a virtual splitter marker (`SPLITTER_MNEMONIC`) when a user splitter or
        // lexical scope boundary exists at `pc`. The TUI renders this marker as a
        // full-width horizontal ruler, and the batch exporter skips it via `is_splitter()`.
        if ctx.is_virtual_splitter_at_offset(pc) {
            lines.push(DisassemblyLine {
                address,
                bytes: vec![],
                mnemonic: SPLITTER_MNEMONIC.to_string(),
                operand: String::new(),
                comment: String::new(),
                line_comment: None,
                label: None,
                opcode: None,
                show_bytes: false,
                target_address: None,
                external_label_address: None,
                is_collapsed: false,
                kind: DisassemblyLineKind::Splitter,
                file_offset: None,
                region_id,
            });
        }

        let mut suppress_label = false;
        let mut suppress_line_comment = false;

        let pc_loc = Location::Offset(pc);
        let span_end = ctx.address_map.span_end_at(pc, ctx.data.len());

        if supports_scopes
            && let Some(end_off) = ctx.annotations.get(pc_loc).and_then(|e| e.scope)
            && current_scope_end_pc.is_none()
        {
            let end = end_off.min(span_end.saturating_sub(1));
            if pc <= end {
                current_scope_end_pc = Some(end);

                let label_name_opt = if has_active_address_offset(
                    pc_loc,
                    ctx.labels,
                    ctx.annotations,
                    ctx.address_map,
                ) {
                    None
                } else {
                    label_name(pc_loc, ctx.labels, ctx.address_map, formatter, ctx.settings)
                };

                if let Some((label, mnemonic, operand)) =
                    formatter.format_scope_start_at(label_name_opt.as_deref(), address, region_id)
                {
                    current_scope_name = label_name_opt;
                    current_scope_vars = ctx.annotations.scope_vars(pc);

                    let line_comment = ctx
                        .annotations
                        .get(pc_loc)
                        .and_then(|e| e.user_line_comment.clone());

                    let scope_kind = if mnemonic == "{" || mnemonic == "}" {
                        DisassemblyLineKind::ScopeDelimiter
                    } else {
                        DisassemblyLineKind::Instruction
                    };

                    lines.push(DisassemblyLine {
                        address,
                        bytes: vec![],
                        mnemonic,
                        operand: operand.unwrap_or_default(),
                        comment: String::new(),
                        line_comment,
                        label,
                        opcode: None,
                        show_bytes: false,
                        target_address: None,
                        external_label_address: None,
                        is_collapsed: false,
                        kind: scope_kind,
                        file_offset: None,
                        region_id,
                    });

                    if let Some(scope_vars) = current_scope_vars {
                        for (&zp_addr, var_name) in scope_vars {
                            lines.push(DisassemblyLine {
                                address,
                                bytes: vec![],
                                mnemonic: formatter.format_definition(var_name, zp_addr.0, true),
                                operand: String::new(),
                                comment: String::new(),
                                line_comment: None,
                                label: None,
                                opcode: None,
                                show_bytes: false,
                                target_address: None,
                                external_label_address: None,
                                is_collapsed: false,
                                kind: DisassemblyLineKind::ScopeVariable(zp_addr),
                                file_offset: None,
                                region_id,
                            });
                        }
                    }

                    suppress_label = true;
                    suppress_line_comment = true;
                }
            }
        }

        if let Some((_start, end)) = ctx.collapsed_blocks.iter().find(|(s, _)| *s == pc) {
            let clamped_end = (*end).min(span_end.saturating_sub(1)).max(pc);
            let start_addr = ctx
                .address_map
                .offset_to_addr(pc)
                .unwrap_or_else(|| ctx.address_map.physical_addr(pc));
            let end_addr = ctx
                .address_map
                .offset_to_addr(clamped_end)
                .unwrap_or_else(|| ctx.address_map.physical_addr(clamped_end));
            let block_type = ctx.block_types.get(pc).unwrap_or(&BlockType::Code);

            lines.push(DisassemblyLine {
                address: start_addr,
                bytes: vec![],
                mnemonic: format!(
                    "{} Collapsed {} block from ${:04X}-${:04X}",
                    formatter.comment_prefix(),
                    block_type,
                    start_addr,
                    end_addr
                ),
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
                file_offset: Some(pc),
                region_id,
            });

            pc = clamped_end + 1;
            continue;
        }

        let label_name = if suppress_label {
            None
        } else {
            resolve_line_label(
                pc_loc,
                all_local_names.as_ref(),
                ctx.labels,
                ctx.address_map,
                ctx.annotations,
                formatter,
                ctx.settings,
            )
        };

        let side_comment = ctx.side_comment_at(pc_loc, formatter.comment_prefix());
        let line_comment = if suppress_line_comment {
            None
        } else {
            ctx.annotations
                .get(pc_loc)
                .and_then(|e| e.user_line_comment.clone())
        };

        let current_type = ctx.block_types.get(pc).copied().unwrap_or(BlockType::Code);

        let args = HandleArgs {
            pc,
            address,
            formatter,
            label_name,
            side_comment,
            line_comment,
            local_label_names: all_local_names.as_ref(),
            label_scope_names: Some(&label_scope_names),
            current_scope_name: current_scope_name.as_deref(),
            current_scope_vars,
            region_id,
        };

        let chunk = match current_type {
            BlockType::Code => disassemble_code_instruction(opcodes, ctx, args),
            BlockType::DataByte => data_blocks::disassemble_bytes(ctx, args),
            BlockType::DataWord => data_blocks::disassemble_words(ctx, args),
            BlockType::Address => data_blocks::disassemble_addresses(ctx, args),
            BlockType::PetsciiText => data_blocks::disassemble_petscii(ctx, args),
            BlockType::ScreencodeText => data_blocks::disassemble_screencode(ctx, args),
            BlockType::LoHiAddress => handlers::handle_lohi_address(ctx, args),
            BlockType::HiLoAddress => handlers::handle_hilo_address(ctx, args),
            BlockType::LoHiWord => handlers::handle_lohi_word(ctx, args),
            BlockType::HiLoWord => handlers::handle_hilo_word(ctx, args),
            BlockType::ExternalFile => data_blocks::disassemble_external_file(ctx, args),
            BlockType::Undefined => handlers::handle_undefined_byte(ctx, args),
        };

        lines.extend(chunk.lines);
        pc += chunk.bytes_consumed;
    }

    if limit == ctx.data.len() && current_scope_end_pc.is_some() {
        let end_address = ctx
            .address_map
            .offset_to_addr(pc.saturating_sub(1))
            .map_or_else(|| ctx.address_map.physical_addr(pc), |a| a.wrapping_add(1));
        push_scope_end(
            &mut lines,
            formatter,
            end_address,
            active_region.map(|r| r.id),
        );
    }

    if limit == ctx.data.len()
        && let Some(region) = active_region
    {
        push_region_end(
            &mut lines,
            ctx,
            formatter,
            region,
            pc,
            &mut needs_base_reanchor,
        );
    }

    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{
        AddressMap, AnnotationManager, AppState, Assembler, DocumentSettings, Label, LabelKind,
        LabelType, TargetSpace, XRef, XRefKind,
    };
    use std::collections::BTreeSet;

    #[test]
    fn test_pipeline_scope_closes_before_region_end() {
        let mut opcodes = [const { None }; 256];
        for (i, slot) in crate::cpu::opcodes().into_iter().enumerate() {
            opcodes[i] = slot;
        }

        // Bytes: [0..2) Base (NOP, RTS), [2..6) R1 @ $0334 (NOP, NOP, NOP, RTS), [6..8) Base (NOP, RTS)
        let data = vec![0xEA, 0x60, 0xEA, 0xEA, 0xEA, 0x60, 0xEA, 0x60];
        let block_types = vec![BlockType::Code; data.len()];
        let address_map = AddressMap::try_new(
            Addr(0x0801),
            vec![AddressRegion {
                id: RegionId(1),
                file_start: 2,
                file_end: 6,
                kind: RegionKind::Relocated {
                    runtime_origin: Addr(0x0334),
                },
                name: Some("r1".to_string()),
                pre_label: None,
                disallow_inward: false,
                disallow_outward: false,
            }],
            data.len(),
        )
        .expect("valid address map");

        let mut labels = BTreeMap::new();
        labels.insert(
            Location::Offset(0),
            vec![Label {
                name: "base_fn".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::Subroutine,
            }],
        );
        labels.insert(
            Location::Offset(2),
            vec![Label {
                name: "r1_fn".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::Subroutine,
            }],
        );

        let mut annotations = AnnotationManager::default();
        // Scope in Base Space ending right at `R1.file_start - 1` (`1`), and scope inside R1 ending at `R1.file_end - 1` (`5`).
        annotations.update(Location::Offset(0), |e| e.scope = Some(1));
        annotations.update(Location::Offset(2), |e| e.scope = Some(5));

        let cross_refs = BTreeMap::new();
        let splitters = BTreeSet::new();
        let empty_enums = BTreeMap::new();

        for (assembler, expected_scope_start, expected_scope_end) in [
            (Assembler::Tass64, ".block", ".bend"),
            (Assembler::Ca65, ".proc", ".endproc"),
            (Assembler::Kick, "{", "}"),
        ] {
            let settings = DocumentSettings {
                assembler,
                ..Default::default()
            };
            let ctx = DisassemblyContext {
                data: &data,
                block_types: &block_types,
                labels: &labels,
                address_map: &address_map,
                settings: &settings,
                annotations: &annotations,
                cross_refs: &cross_refs,
                collapsed_blocks: &[],
                splitters: &splitters,
                scope_ends: annotations.scope_ends_set(),
                enums: &empty_enums,
                user_global_enums: &empty_enums,
                builtin_enums: &empty_enums,
            };

            let lines = disassemble_ctx(&opcodes, &ctx);

            let region_start_idx = lines
                .iter()
                .position(|l| l.kind == DisassemblyLineKind::RegionStart(RegionId(1)))
                .expect("RegionStart(R1) must exist");
            let region_end_idx = lines
                .iter()
                .position(|l| l.kind == DisassemblyLineKind::RegionEnd(RegionId(1)))
                .expect("RegionEnd(R1) must exist");

            // Base scope must close BEFORE RegionStart(R1).
            let base_scope_end_idx = lines
                .iter()
                .position(|l| l.mnemonic == expected_scope_end)
                .expect("Base ScopeEnd must exist");
            assert!(
                base_scope_end_idx < region_start_idx,
                "{assembler:?}: Base ScopeEnd ({base_scope_end_idx}) must precede RegionStart(R1) ({region_start_idx})"
            );

            // Inside R1: RegionStart(R1) -> ScopeStart -> instructions -> ScopeEnd -> RegionEnd(R1).
            let r1_slice = &lines[region_start_idx..=region_end_idx];
            let r1_scope_start = r1_slice
                .iter()
                .position(|l| {
                    l.kind != DisassemblyLineKind::RegionStart(RegionId(1))
                        && l.mnemonic == expected_scope_start
                })
                .expect("R1 ScopeStart must exist");
            let r1_scope_end = r1_slice
                .iter()
                .rposition(|l| {
                    l.kind != DisassemblyLineKind::RegionEnd(RegionId(1))
                        && l.mnemonic == expected_scope_end
                })
                .expect("R1 ScopeEnd must exist");

            assert!(
                0 < r1_scope_start
                    && r1_scope_start < r1_scope_end
                    && r1_scope_end < r1_slice.len() - 1,
                "{assembler:?}: expected RegionStart -> ScopeStart -> instructions -> ScopeEnd -> RegionEnd, got {:?}",
                r1_slice
                    .iter()
                    .map(|l| (&l.kind, &l.mnemonic))
                    .collect::<Vec<_>>()
            );
            let comment_prefix = if assembler == Assembler::Kick {
                "//"
            } else {
                ";"
            };
            assert!(
                !r1_slice[r1_slice.len() - 1].is_unindented_scope(comment_prefix),
                "{assembler:?}: RegionEnd must never be classified as ScopeDelimiter"
            );
        }
    }

    #[test]
    fn test_pipeline_non_addressable_raw_bytes_hard_breaks_and_prelabel_xref() {
        let mut opcodes = [const { None }; 256];
        for (i, slot) in crate::cpu::opcodes().into_iter().enumerate() {
            opcodes[i] = slot;
        }

        // Layout:
        // [0..6):   Base ($0801..=$0806): LDA $0807,X (BD 07 08) [PreLabel], LDA $0334 (AD 34 03) [ambiguous/pinned]
        // [6..10):  R1 ($0334..=$0337, phys $0807, pre_label = "r1_src"): Code [EA, EA, EA, 00] (3x NOP + BRK at R1 end-1)
        // [10..12): R2 ($0334..=$0335): PETSCII "XY"
        // [12..15): R3 NonAddressable: raw bytes [0xDE, 0xAD, 0xBE] (marked BlockType::Code/ExternalFile to verify override!)
        let data = vec![
            0xBD, 0x07, 0x08, // [0..3) LDA $0807,X -> PreLabel R1 ("r1_src")
            0xAD, 0x34, 0x03, // [3..6) LDA $0334 -> Ambiguous (R1 & R2)
            0xEA, 0xEA, 0xEA,
            0x00, // [6..10) R1: 3x NOP + BRK at boundary (must stay 1 byte!)
            0x58, 0x59, // [10..12) R2: PETSCII "XY"
            0xDE, 0xAD, 0xBE, // [12..15) R3: NonAddressable
        ];
        let mut block_types = vec![BlockType::Code; data.len()];
        block_types[10] = BlockType::PetsciiText;
        block_types[11] = BlockType::PetsciiText;
        block_types[12] = BlockType::ExternalFile;
        block_types[13] = BlockType::ExternalFile;
        block_types[14] = BlockType::ExternalFile;

        let address_map = AddressMap::try_new(
            Addr(0x0801),
            vec![
                AddressRegion {
                    id: RegionId(1),
                    file_start: 6,
                    file_end: 10,
                    kind: RegionKind::Relocated {
                        runtime_origin: Addr(0x0334),
                    },
                    name: Some("r1".to_string()),
                    pre_label: Some("r1_src".to_string()),
                    disallow_inward: false,
                    disallow_outward: false,
                },
                AddressRegion {
                    id: RegionId(2),
                    file_start: 10,
                    file_end: 12,
                    kind: RegionKind::Relocated {
                        runtime_origin: Addr(0x0334),
                    },
                    name: Some("r2".to_string()),
                    pre_label: None,
                    disallow_inward: false,
                    disallow_outward: false,
                },
                AddressRegion {
                    id: RegionId(3),
                    file_start: 12,
                    file_end: 15,
                    kind: RegionKind::NonAddressable,
                    name: Some("pad".to_string()),
                    pre_label: None,
                    disallow_inward: false,
                    disallow_outward: false,
                },
            ],
            data.len(),
        )
        .expect("valid 3-region map");

        let mut labels = BTreeMap::new();
        labels.insert(
            Location::Offset(6),
            vec![Label {
                name: "r1_entry".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::Subroutine,
            }],
        );
        labels.insert(
            Location::Offset(10),
            vec![Label {
                name: "r2_entry".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::Subroutine,
            }],
        );
        // Label inside NonAddressable must NOT be emitted
        labels.insert(
            Location::Offset(12),
            vec![Label {
                name: "na_should_ignore".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::UserDefined,
            }],
        );

        let annotations = AnnotationManager::default();
        let mut cross_refs = BTreeMap::new();
        cross_refs.insert(
            Location::PreLabel(RegionId(1)),
            vec![XRef::new_with_offset(Addr(0x0801), 0, XRefKind::Offset)],
        );
        let splitters = BTreeSet::new();
        let empty_enums = BTreeMap::new();
        let settings = DocumentSettings {
            assembler: Assembler::Tass64,
            brk_single_byte: false,
            ..Default::default()
        };

        let ctx = DisassemblyContext {
            data: &data,
            block_types: &block_types,
            labels: &labels,
            address_map: &address_map,
            settings: &settings,
            annotations: &annotations,
            cross_refs: &cross_refs,
            collapsed_blocks: &[],
            splitters: &splitters,
            scope_ends: annotations.scope_ends_set(),
            enums: &empty_enums,
            user_global_enums: &empty_enums,
            builtin_enums: &empty_enums,
        };

        let lines = disassemble_ctx(&opcodes, &ctx);

        // 1. Copy-loop LDA $0807,X resolves to `r1_src,x`
        let copy_lda = lines
            .iter()
            .find(|l| l.file_offset == Some(0))
            .expect("copy LDA line");
        assert_eq!(copy_lda.operand, "r1_src,x");

        // 2. Unpinned LDA $0334 renders hex with "ambiguous overlay" comment
        let ambig_lda = lines
            .iter()
            .find(|l| l.file_offset == Some(3))
            .expect("ambiguous LDA line");
        assert_eq!(ambig_lda.operand, "$0334");
        assert!(ambig_lda.comment.contains("ambiguous overlay"));

        // 3. PreLabel emitted at physical address $0807 BEFORE RegionStart(R1) with pre_label_xrefs
        let pre_idx = lines
            .iter()
            .position(|l| l.kind == DisassemblyLineKind::PreLabel(RegionId(1)))
            .expect("PreLabel(R1) line");
        let r1_start_idx = lines
            .iter()
            .position(|l| l.kind == DisassemblyLineKind::RegionStart(RegionId(1)))
            .expect("RegionStart(R1) line");
        assert!(pre_idx < r1_start_idx);
        assert_eq!(lines[pre_idx].address, Addr(0x0807));
        assert_eq!(lines[pre_idx].label.as_deref(), Some("r1_src"));
        assert!(lines[pre_idx].comment.contains("x-ref: $0801"));

        // 4. BRK at offset 9 (R1.file_end - 1) must NOT consume offset 10 (R2.file_start)
        let brk_line = lines
            .iter()
            .find(|l| l.file_offset == Some(9))
            .expect("BRK boundary line at offset 9");
        assert_eq!(brk_line.bytes, vec![0x00]);
        assert_eq!(brk_line.region_id, Some(RegionId(1)));

        // 5. NonAddressable emits raw `.byte $de, $ad, $be` with Addr::ZERO and no label
        let na_line = lines
            .iter()
            .find(|l| l.file_offset == Some(12))
            .expect("NonAddressable line at offset 12");
        assert_eq!(na_line.address, Addr::ZERO);
        assert_eq!(na_line.mnemonic, ".byte");
        assert_eq!(na_line.operand, "$de, $ad, $be");
        assert_eq!(na_line.label, None);
        assert_eq!(na_line.region_id, Some(RegionId(3)));

        // 6. Pinning offset 3 to TargetSpace::Region(R2) resolves `r2_entry` without ambiguous note
        let mut pinned_annotations = AnnotationManager::default();
        pinned_annotations.update(Location::Offset(3), |e| {
            e.target_region = Some(TargetSpace::Region(RegionId(2)));
        });
        let pinned_ctx = DisassemblyContext {
            annotations: &pinned_annotations,
            scope_ends: pinned_annotations.scope_ends_set(),
            ..ctx
        };
        let pinned_lines = disassemble_ctx(&opcodes, &pinned_ctx);
        let pinned_lda = pinned_lines
            .iter()
            .find(|l| l.file_offset == Some(3))
            .expect("pinned LDA line");
        assert_eq!(pinned_lda.operand, "r2_entry");
        assert!(!pinned_lda.comment.contains("ambiguous overlay"));
    }

    #[test]
    fn test_non_addressable_with_pre_label_emits_pre_label_and_ca65_reanchor() {
        let mut opcodes = [const { None }; 256];
        for (i, slot) in crate::cpu::opcodes().into_iter().enumerate() {
            opcodes[i] = slot;
        }
        // [0..2)   Base ($0801..=$0802): NOP, RTS
        // [2..5)   R1 (Relocated $0334..=$0336, phys $0803): LDA #$01, RTS
        // [5..8)   R2 (NonAddressable, phys $0806, pre_label = Some("na_src")): DE AD BE
        // [8..10)  Base ($0809..=$080A): NOP, RTS
        let data = vec![0xEA, 0x60, 0xA9, 0x01, 0x60, 0xDE, 0xAD, 0xBE, 0xEA, 0x60];
        let block_types = vec![BlockType::Code; data.len()];
        let address_map = AddressMap::try_new(
            Addr(0x0801),
            vec![
                AddressRegion {
                    id: RegionId(1),
                    file_start: 2,
                    file_end: 5,
                    kind: RegionKind::Relocated {
                        runtime_origin: Addr(0x0334),
                    },
                    name: Some("r1".to_string()),
                    pre_label: None,
                    disallow_inward: false,
                    disallow_outward: false,
                },
                AddressRegion {
                    id: RegionId(2),
                    file_start: 5,
                    file_end: 8,
                    kind: RegionKind::NonAddressable,
                    name: Some("na_blob".to_string()),
                    pre_label: Some("na_src".to_string()),
                    disallow_inward: false,
                    disallow_outward: false,
                },
            ],
            data.len(),
        )
        .expect("valid address map");

        let labels = BTreeMap::new();
        let annotations = AnnotationManager::default();
        let mut cross_refs = BTreeMap::new();
        cross_refs.insert(
            Location::PreLabel(RegionId(2)),
            vec![XRef::new(Addr(0x0809), XRefKind::Read)],
        );
        let splitters = BTreeSet::new();
        let empty_enums = BTreeMap::new();
        let settings = DocumentSettings {
            assembler: Assembler::Ca65,
            ..Default::default()
        };

        let ctx = DisassemblyContext {
            data: &data,
            block_types: &block_types,
            labels: &labels,
            address_map: &address_map,
            settings: &settings,
            annotations: &annotations,
            cross_refs: &cross_refs,
            collapsed_blocks: &[],
            splitters: &splitters,
            scope_ends: annotations.scope_ends_set(),
            enums: &empty_enums,
            user_global_enums: &empty_enums,
            builtin_enums: &empty_enums,
        };

        let lines = disassemble_ctx(&opcodes, &ctx);
        let region_events: Vec<(DisassemblyLineKind, Addr, String, String, Option<String>)> = lines
            .iter()
            .filter(|l| {
                matches!(
                    l.kind,
                    DisassemblyLineKind::RegionStart(_)
                        | DisassemblyLineKind::RegionEnd(_)
                        | DisassemblyLineKind::PreLabel(_)
                )
            })
            .map(|l| {
                (
                    l.kind,
                    l.address,
                    l.mnemonic.clone(),
                    l.operand.clone(),
                    l.label.clone(),
                )
            })
            .collect();

        // R1 -> R2 (NonAddressable with pre_label) -> BaseSpace:
        // R1 exits with `.reloc`, R2 re-anchors physical PC (`$0806`) BEFORE `na_src`,
        // and returning to BaseSpace emits no redundant `.org`.
        assert_eq!(
            region_events,
            vec![
                (
                    DisassemblyLineKind::RegionStart(RegionId(1)),
                    Addr(0x0334),
                    ".org".to_string(),
                    "$0334".to_string(),
                    None,
                ),
                (
                    DisassemblyLineKind::RegionEnd(RegionId(1)),
                    Addr(0x0337),
                    ".reloc".to_string(),
                    String::new(),
                    None,
                ),
                (
                    DisassemblyLineKind::RegionStart(RegionId(2)),
                    Addr(0x0806),
                    ".org".to_string(),
                    "$0806".to_string(),
                    None,
                ),
                (
                    DisassemblyLineKind::PreLabel(RegionId(2)),
                    Addr(0x0806),
                    String::new(),
                    String::new(),
                    Some("na_src".to_string()),
                ),
            ]
        );

        let pre_line = lines
            .iter()
            .find(|l| l.kind == DisassemblyLineKind::PreLabel(RegionId(2)))
            .expect("PreLabel(R2) line");
        assert!(pre_line.comment.contains("x-ref: $0809"));
    }

    #[test]
    fn test_scope_end_before_region_does_not_leak_virtual_splitter_into_next_region() {
        let mut state = AppState::new();
        state
            .load_binary(Addr(0x0801), vec![0xEA; 8])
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
        state
            .create_add_scope_command(0, 3)
            .expect("add Base Space scope [0..=3]")
            .command
            .apply(&mut state);
        state.disassemble();

        assert!(
            !state.disassembly.iter().any(
                |l| l.kind == DisassemblyLineKind::Splitter && l.region_id == Some(RegionId(1))
            ),
            "Scope ending at offset 3 must not leak a virtual splitter into R1 at offset 4"
        );
    }

    #[test]
    fn test_non_addressable_region_renders_and_splits_user_comments() {
        use crate::state::CommentKind;

        let mut state = AppState::new();
        state
            .load_binary(Addr(0x0800), vec![0x01, 0x02, 0x03, 0x04])
            .expect("load fixture");
        state.block_types = vec![BlockType::DataByte; 4];
        state
            .create_add_region_command(AddressRegion {
                id: RegionId(1),
                file_start: 0,
                file_end: 4,
                kind: RegionKind::NonAddressable,
                name: None,
                pre_label: None,
                disallow_inward: false,
                disallow_outward: false,
            })
            .expect("add R1")
            .apply(&mut state);
        state
            .create_set_comment_command_at(
                Location::Offset(0),
                Some("pad header"),
                CommentKind::Side,
            )
            .apply(&mut state);
        state
            .create_set_comment_command_at(
                Location::Offset(2),
                Some("second half"),
                CommentKind::Line,
            )
            .apply(&mut state);
        state.disassemble();

        let na_rows: Vec<&DisassemblyLine> = state
            .disassembly
            .iter()
            .filter(|l| l.file_offset.is_some())
            .collect();
        assert_eq!(na_rows.len(), 2);
        assert_eq!(na_rows[0].file_offset, Some(0));
        assert_eq!(na_rows[0].bytes, vec![0x01, 0x02]);
        assert_eq!(na_rows[0].comment, "pad header");
        assert_eq!(na_rows[1].file_offset, Some(2));
        assert_eq!(na_rows[1].bytes, vec![0x03, 0x04]);
        assert_eq!(na_rows[1].line_comment.as_deref(), Some("second half"));
    }

    #[test]
    fn test_pipeline_terminates_on_inverted_collapsed_blocks_and_zero_line_widths() {
        let mut state = AppState::new();
        state
            .load_binary(Addr(0x0800), vec![0x01, 0x02, 0x03, 0x04, 0x05, 0x06])
            .expect("load fixture");
        state.block_types = vec![
            BlockType::Code,
            BlockType::Code,
            BlockType::ExternalFile,
            BlockType::ExternalFile,
            BlockType::LoHiAddress,
            BlockType::LoHiAddress,
        ];
        state.settings.bytes_per_line = 0;
        state.settings.addresses_per_line = 0;
        // Inverted collapsed entry `(1, 0)` must clamp cleanly instead of looping backward.
        state.collapsed_blocks.push((1, 0));
        state.disassemble();
        assert!(!state.disassembly.is_empty());

        let mut na_state = AppState::new();
        na_state
            .load_binary(Addr(0x0800), vec![0x01, 0x02, 0x03, 0x04])
            .expect("load na fixture");
        na_state
            .create_add_region_command(AddressRegion {
                id: RegionId(1),
                file_start: 0,
                file_end: 4,
                kind: RegionKind::NonAddressable,
                name: None,
                pre_label: None,
                disallow_inward: false,
                disallow_outward: false,
            })
            .expect("add R1")
            .apply(&mut na_state);
        na_state.collapsed_blocks.push((2, 0));
        na_state.disassemble();
        assert!(!na_state.disassembly.is_empty());
    }
}
