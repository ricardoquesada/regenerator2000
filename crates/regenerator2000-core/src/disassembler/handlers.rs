//! Block-level handlers for split low/high byte tables (`LoHiAddress`, `HiLoAddress`,
//! `LoHiWord`, `HiLoWord`) and undefined bytes (`Undefined`).
//!
//! For `LoHiAddress` and `HiLoAddress` tables, `handle_split_byte_table` pairs low and high
//! halves within each splitter- or comment-partitioned sub-block. Non-zero
//! [`SymbolicOffset`](crate::state::SymbolicOffset) expressions wrap in parentheses inside unary
//! `<` and `>` byte extractors (`<(sub_C100 - 1)`, `>(sub_C100 - 1)`).

use super::context::{DisassemblyContext, HandleArgs};
use super::symbols::{resolve_line_label, resolve_target_symbol};
use super::{DisassembledChunk, DisassemblyLine, DisassemblyLineKind};
use crate::state::{Addr, BlockType, Location, OffsetAddressing, OffsetParentheses};

/// Disassembles a split address table where the low bytes precede the high bytes.
#[must_use]
pub fn handle_lohi_address(ctx: &DisassemblyContext, args: HandleArgs) -> DisassembledChunk {
    handle_split_byte_table(ctx, BlockType::LoHiAddress, false, args)
}

/// Disassembles a split address table where the high bytes precede the low bytes.
#[must_use]
pub fn handle_hilo_address(ctx: &DisassemblyContext, args: HandleArgs) -> DisassembledChunk {
    handle_split_byte_table(ctx, BlockType::HiLoAddress, true, args)
}

/// Disassembles a split 16-bit word table where the low bytes precede the high bytes.
#[must_use]
pub fn handle_lohi_word(ctx: &DisassemblyContext, args: HandleArgs) -> DisassembledChunk {
    handle_split_byte_table(ctx, BlockType::LoHiWord, false, args)
}

/// Disassembles a split 16-bit word table where the high bytes precede the low bytes.
#[must_use]
pub fn handle_hilo_word(ctx: &DisassemblyContext, args: HandleArgs) -> DisassembledChunk {
    handle_split_byte_table(ctx, BlockType::HiLoWord, true, args)
}

/// Disassembles a contiguous split-byte table of `target_type`.
///
/// The table consists of `pair_count` low bytes and `pair_count` high bytes.
/// When `hi_first` is `true`, the high-byte half comes first. Otherwise, the low-byte half
/// comes first.
fn handle_split_byte_table(
    ctx: &DisassemblyContext,
    target_type: BlockType,
    hi_first: bool,
    args: HandleArgs,
) -> DisassembledChunk {
    let HandleArgs {
        pc,
        address,
        formatter,
        label_name,
        side_comment,
        line_comment,
        local_label_names,
        label_scope_names,
        current_scope_name,
        current_scope_vars,
        region_id,
    } = args;

    let span_end = ctx.address_map.span_end_at(pc, ctx.data.len());
    let mut count = 0;
    while pc + count < span_end {
        let current_pc = pc + count;
        if count > 0 && ctx.is_split_table_subblock_boundary_at_offset(current_pc) {
            break;
        }
        if ctx.block_types.get(current_pc) != Some(&target_type) {
            break;
        }
        count += 1;
    }

    let pair_count = count / 2;
    if pair_count == 0 {
        return handle_undefined_byte(
            ctx,
            HandleArgs {
                pc,
                address,
                formatter,
                label_name,
                side_comment,
                line_comment,
                local_label_names,
                label_scope_names,
                current_scope_name,
                current_scope_vars,
                region_id,
            },
        );
    }

    let total_bytes = pair_count * 2;
    let split_offset = pair_count;
    let is_address_block =
        target_type == BlockType::LoHiAddress || target_type == BlockType::HiLoAddress;

    let pair_entries: Vec<(String, Option<&str>)> = (0..pair_count)
        .map(|idx| {
            let val = if hi_first {
                let hi = ctx.data[pc + idx];
                let lo = ctx.data[pc + split_offset + idx];
                u16::from(hi) << 8 | u16::from(lo)
            } else {
                let lo = ctx.data[pc + idx];
                let hi = ctx.data[pc + split_offset + idx];
                u16::from(hi) << 8 | u16::from(lo)
            };
            let target_addr = Addr(val);

            if !is_address_block {
                return (formatter.format_address(target_addr), None);
            }

            // Check canonical `first_loc` first and fall back to `second_loc` for hand-edited
            // projects; pass `OffsetParentheses::Parenthesized` so `<` and `>` bind after `+/-`
            // (`<(sub_C100 - 1)`, `>(sub_C100 - 1)`).
            let first_loc = Location::Offset(pc + idx);
            let second_loc = Location::Offset(pc + split_offset + idx);
            let pinned_space = ctx
                .annotations
                .get(first_loc)
                .and_then(|e| e.target_region)
                .or_else(|| {
                    ctx.annotations
                        .get(second_loc)
                        .and_then(|e| e.target_region)
                });
            let resolution = ctx.address_map.resolve_target(
                Some(pc + idx),
                target_addr,
                pinned_space,
                ctx.data.len(),
            );
            let resolved = resolve_target_symbol(
                first_loc,
                Some(second_loc),
                &resolution,
                target_addr,
                OffsetAddressing::Absolute,
                ctx.address_map,
                ctx.labels,
                ctx.settings,
                ctx.annotations,
                local_label_names,
                label_scope_names,
                current_scope_name,
                current_scope_vars,
                formatter.scope_resolution_separator(),
                formatter.local_label_prefix(),
                OffsetParentheses::Parenthesized,
                |base| formatter.format_address(base),
            );
            let comment = if resolved.is_ambiguous_without_override {
                Some("ambiguous overlay")
            } else {
                resolved
                    .effective_loc
                    .and_then(|eff| ctx.target_comment_at(eff))
                    .or_else(|| {
                        resolved
                            .sym
                            .and_then(|s| ctx.target_comment_for_base(s.base))
                    })
            };
            (
                resolved
                    .label
                    .unwrap_or_else(|| formatter.format_address(target_addr)),
                comment,
            )
        })
        .collect();

    let mut lines = Vec::new();

    for (chunk_offset, is_lo) in [(0, !hi_first), (split_offset, hi_first)] {
        let prefix = if is_lo { '<' } else { '>' };
        let mut i = 0;
        let max_per_line = ctx.settings.addresses_per_line.max(1);
        while i < pair_count {
            let chunk_size = (pair_count - i).min(max_per_line);
            let mut bytes = Vec::with_capacity(chunk_size);
            let mut operands = Vec::with_capacity(chunk_size);
            let mut target_comments = Vec::new();

            for k in 0..chunk_size {
                bytes.push(ctx.data[pc + chunk_offset + i + k]);
                let (ref label_part, target_comment) = pair_entries[i + k];
                operands.push(format!("{prefix}{label_part}"));
                if let Some(tc) = target_comment
                    && (tc != "ambiguous overlay" || !target_comments.contains(&tc))
                {
                    target_comments.push(tc);
                }
            }

            let is_first_line = chunk_offset == 0 && i == 0;
            let current_line_off = pc + chunk_offset + i;
            let current_line_loc = Location::Offset(current_line_off);
            let current_line_addr = ctx
                .address_map
                .offset_to_addr(current_line_off)
                .unwrap_or_else(|| ctx.address_map.physical_addr(current_line_off));

            let (line_label, mut line_side_comment, line_line_comment) = if is_first_line {
                (
                    label_name.clone(),
                    side_comment.clone(),
                    line_comment.clone(),
                )
            } else {
                (
                    resolve_line_label(
                        current_line_loc,
                        local_label_names,
                        ctx.labels,
                        ctx.address_map,
                        ctx.annotations,
                        formatter,
                        ctx.settings,
                    ),
                    ctx.side_comment_at(current_line_loc, formatter.comment_prefix()),
                    ctx.annotations
                        .get(current_line_loc)
                        .and_then(|e| e.user_line_comment.clone()),
                )
            };

            for tc in target_comments {
                if !line_side_comment.is_empty() {
                    line_side_comment.push_str("; ");
                }
                line_side_comment.push_str(tc);
            }

            lines.push(DisassemblyLine {
                address: current_line_addr,
                bytes,
                mnemonic: formatter.byte_directive().to_string(),
                operand: operands.join(", "),
                comment: line_side_comment,
                line_comment: line_line_comment,
                label: line_label,
                opcode: None,
                show_bytes: false,
                target_address: None,
                external_label_address: None,
                is_collapsed: false,
                kind: DisassemblyLineKind::Instruction,
                file_offset: Some(current_line_off),
                region_id,
            });

            i += chunk_size;
        }
    }

    DisassembledChunk {
        bytes_consumed: total_bytes,
        lines,
    }
}

/// Disassembles a single undefined byte (`BlockType::Undefined`) as a 1-byte directive.
#[must_use]
pub fn handle_undefined_byte(ctx: &DisassemblyContext, args: HandleArgs) -> DisassembledChunk {
    let HandleArgs {
        pc,
        address,
        formatter,
        label_name,
        side_comment,
        line_comment,
        region_id,
        ..
    } = args;
    let b = ctx.data[pc];
    DisassembledChunk {
        bytes_consumed: 1,
        lines: vec![DisassemblyLine {
            address,
            bytes: vec![b],
            mnemonic: formatter.byte_directive().to_string(),
            operand: formatter.format_byte(b),
            comment: side_comment,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disassembler::formatter_64tass::TassFormatter;
    use crate::state::{
        AddressMap, AddressRegion, AnnotationManager, BlockType, DocumentSettings, Label,
        LabelKind, LabelType, RegionId, RegionKind, TargetSpace,
    };
    use std::collections::{BTreeMap, BTreeSet};

    #[test]
    fn test_split_table_pinned_target_region_falls_back_to_second_loc_when_first_has_comment() {
        // 2-byte LoHiAddress split table at offsets [0, 1] referencing $0804 (ambiguous between
        // Base $0804 at offset 4 and Relocated R1 $0804 at offset 2). Offset 0 has a side comment
        // (`target_region: None`) and offset 1 carries `target_region: Some(TargetSpace::Region(RegionId(1)))`.
        let data = vec![0x04, 0x08, 0xEA, 0xEA, 0xEA, 0xEA];
        let block_types = vec![
            BlockType::LoHiAddress,
            BlockType::LoHiAddress,
            BlockType::Code,
            BlockType::Code,
            BlockType::Code,
            BlockType::Code,
        ];
        let address_map = AddressMap::try_new(
            Addr(0x0800),
            vec![AddressRegion {
                id: RegionId(1),
                file_start: 2,
                file_end: 4,
                kind: RegionKind::Relocated {
                    runtime_origin: Addr(0x0804),
                },
                name: None,
                pre_label: None,
                disallow_inward: false,
                disallow_outward: false,
            }],
            data.len(),
        )
        .expect("valid address map");

        let mut labels = BTreeMap::new();
        labels.insert(
            Location::Offset(2),
            vec![Label {
                name: "r1_target".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::AbsoluteAddress,
            }],
        );
        labels.insert(
            Location::Offset(4),
            vec![Label {
                name: "base_target".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::AbsoluteAddress,
            }],
        );
        let mut annotations = AnnotationManager::default();
        annotations.update(Location::Offset(0), |e| {
            e.user_side_comment = Some("lo byte note".to_string());
        });
        annotations.update(Location::Offset(1), |e| {
            e.target_region = Some(TargetSpace::Region(RegionId(1)));
        });

        let cross_refs = BTreeMap::new();
        let splitters = BTreeSet::new();
        let empty_enums = BTreeMap::new();
        let settings = DocumentSettings::default();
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
        let formatter = TassFormatter;
        let args = HandleArgs {
            pc: 0,
            address: Addr(0x0800),
            formatter: &formatter,
            label_name: None,
            side_comment: "lo byte note".to_string(),
            line_comment: None,
            local_label_names: None,
            label_scope_names: None,
            current_scope_name: None,
            current_scope_vars: None,
            region_id: None,
        };

        let chunk = handle_split_byte_table(&ctx, BlockType::LoHiAddress, false, args);
        assert_eq!(chunk.bytes_consumed, 2);
        assert_eq!(chunk.lines[0].operand, "<r1_target");
        assert_eq!(chunk.lines[1].operand, ">r1_target");
    }
}
