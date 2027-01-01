//! Data block disassemblers for bytes, words, address pointers, PETSCII text, screen codes,
//! and external binary includes.

use crate::disassembler::context::{DisassemblyContext, HandleArgs};
use crate::disassembler::formatter::{Formatter, TextFragment};
use crate::disassembler::symbols::resolve_target_symbol;
use crate::disassembler::{DisassembledChunk, DisassemblyLine, DisassemblyLineKind};
use crate::state::{Addr, BlockType, Location, OffsetAddressing, OffsetParentheses, RegionId};

/// Counts how many contiguous `DataByte` bytes starting at `pc` share the same byte value
/// without crossing a splitter, label, cross-reference, user comment, or region boundary.
fn measure_fill_run(ctx: &DisassemblyContext<'_>, pc: usize) -> usize {
    let Some(&fill_byte) = ctx.data.get(pc) else {
        return 0;
    };
    let span_end = ctx.address_map.span_end_at(pc, ctx.data.len());
    let mut run_len = 0usize;

    for i in 0..span_end.saturating_sub(pc) {
        let cur_pc = pc + i;

        if ctx.block_types.get(cur_pc) != Some(&BlockType::DataByte)
            || ctx.data.get(cur_pc) != Some(&fill_byte)
        {
            break;
        }
        if i > 0
            && (ctx.breaks_data_group_at_offset(cur_pc)
                || ctx
                    .cross_refs
                    .get(&Location::Offset(cur_pc))
                    .is_some_and(|v| !v.is_empty()))
        {
            break;
        }
        run_len += 1;
    }

    run_len
}

/// Disassembles a contiguous run of identical `DataByte` bytes as a fill directive
/// when the run length meets or exceeds `ctx.settings.fill_run_threshold`.
#[must_use]
pub fn disassemble_fill_run(
    ctx: &DisassemblyContext<'_>,
    args: &HandleArgs<'_>,
) -> Option<DisassembledChunk> {
    let threshold = ctx.settings.fill_run_threshold;
    let pc = args.pc;
    if threshold == 0 || pc >= ctx.data.len() {
        return None;
    }

    let fill_byte = *ctx.data.get(pc)?;
    let run_len = measure_fill_run(ctx, pc);
    if run_len < threshold {
        return None;
    }

    let run_bytes = ctx.data.get(pc..pc + run_len)?.to_vec();
    let formatter = args.formatter;

    Some(DisassembledChunk {
        bytes_consumed: run_len,
        lines: vec![DisassemblyLine {
            address: args.address,
            bytes: run_bytes,
            mnemonic: formatter.fill_directive().to_string(),
            operand: format!("{run_len}, {}", formatter.format_byte(fill_byte)),
            comment: args.side_comment.clone(),
            line_comment: args.line_comment.clone(),
            label: args.label_name.clone(),
            opcode: None,
            show_bytes: false,
            target_address: None,
            external_label_address: None,
            is_collapsed: false,
            kind: DisassemblyLineKind::Instruction,
            file_offset: Some(pc),
            region_id: args.region_id,
        }],
    })
}

/// Disassembles byte data blocks (`BlockType::DataByte`).
#[must_use]
pub fn disassemble_bytes(ctx: &DisassemblyContext<'_>, args: HandleArgs<'_>) -> DisassembledChunk {
    if let Some(res) = disassemble_fill_run(ctx, &args) {
        return res;
    }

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

    let span_end = ctx.address_map.span_end_at(pc, ctx.data.len());
    let mut bytes = Vec::new();
    let mut operands = Vec::new();
    let mut count = 0;
    let threshold = ctx.settings.fill_run_threshold;

    let max_per_line = ctx.settings.bytes_per_line.max(1);
    while pc + count < span_end && count < max_per_line {
        let current_pc = pc + count;

        if ctx.block_types.get(current_pc) != Some(&BlockType::DataByte) {
            break;
        }
        if count > 0 && ctx.breaks_data_group_at_offset(current_pc) {
            break;
        }
        if count > 0 && threshold > 0 && measure_fill_run(ctx, current_pc) >= threshold {
            break;
        }

        if let Some(&b) = ctx.data.get(current_pc) {
            bytes.push(b);
            let formatted_val =
                if let Some(resolved) = ctx.resolve_enum_value_at(current_pc, u16::from(b)) {
                    formatter.format_enum_reference(&resolved.enum_name, &resolved.variant_name)
                } else {
                    formatter.format_byte(b)
                };
            operands.push(formatted_val);
            count += 1;
        } else {
            break;
        }
    }

    if count == 0 {
        return disassemble_partial_data(
            ctx,
            pc,
            formatter,
            label_name,
            &side_comment,
            line_comment,
            "DataByte",
        );
    }

    DisassembledChunk {
        bytes_consumed: count,
        lines: vec![DisassemblyLine {
            address,
            bytes,
            mnemonic: formatter.byte_directive().to_string(),
            operand: operands.join(", "),
            comment: side_comment,
            line_comment,
            label: label_name,
            opcode: None,
            show_bytes: false,
            target_address: None,
            external_label_address: None,
            is_collapsed: false,
            kind: DisassemblyLineKind::Instruction,
            file_offset: Some(pc),
            region_id,
        }],
    }
}

/// Disassembles 16-bit word data blocks (`BlockType::DataWord`).
#[must_use]
pub fn disassemble_words(ctx: &DisassemblyContext<'_>, args: HandleArgs<'_>) -> DisassembledChunk {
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

    let span_end = ctx.address_map.span_end_at(pc, ctx.data.len());
    let mut bytes = Vec::new();
    let mut operands = Vec::new();
    let mut count = 0;

    while pc + (count * 2) + 1 < span_end && count < ctx.settings.addresses_per_line.max(1) {
        let current_pc_start = pc + (count * 2);

        if ctx.block_types.get(current_pc_start) != Some(&BlockType::DataWord)
            || ctx.block_types.get(current_pc_start + 1) != Some(&BlockType::DataWord)
        {
            break;
        }
        if count > 0 && ctx.breaks_data_group_at_offset(current_pc_start) {
            break;
        }
        if ctx.is_virtual_splitter_at_offset(current_pc_start + 1) {
            break;
        }

        if let (Some(&low), Some(&high)) = (
            ctx.data.get(current_pc_start),
            ctx.data.get(current_pc_start + 1),
        ) {
            let val = u16::from(high) << 8 | u16::from(low);
            bytes.push(low);
            bytes.push(high);
            let formatted_val =
                if let Some(resolved) = ctx.resolve_enum_value_at(current_pc_start, val) {
                    formatter.format_enum_reference(&resolved.enum_name, &resolved.variant_name)
                } else {
                    formatter.format_address(Addr(val))
                };
            operands.push(formatted_val);
            count += 1;
        } else {
            break;
        }
    }

    if count > 0 {
        DisassembledChunk {
            bytes_consumed: count * 2,
            lines: vec![DisassemblyLine {
                address,
                bytes,
                mnemonic: formatter.word_directive().to_string(),
                operand: operands.join(", "),
                comment: side_comment,
                line_comment,
                label: label_name,
                opcode: None,
                show_bytes: false,
                target_address: None,
                external_label_address: None,
                is_collapsed: false,
                kind: DisassemblyLineKind::Instruction,
                file_offset: Some(pc),
                region_id,
            }],
        }
    } else {
        disassemble_partial_data(
            ctx,
            pc,
            formatter,
            label_name,
            &side_comment,
            line_comment,
            "Word",
        )
    }
}

/// Disassembles 16-bit address pointers ([`BlockType::Address`], `.word` / `!word`).
///
/// Resolves each 2-byte word through `resolve_target_symbol` without outer parentheses
/// (such as `.word sub_C100 - 1, sub_C200`). Falls back to `sym.base` for target side comments.
/// Keeps [`DisassemblyLine::target_address`] as `None` so data tables omit control-flow jump arrows.
#[must_use]
pub fn disassemble_addresses(
    ctx: &DisassemblyContext<'_>,
    args: HandleArgs<'_>,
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

    let span_end = ctx.address_map.span_end_at(pc, ctx.data.len());
    let mut bytes = Vec::new();
    let mut operands = Vec::new();
    let mut count = 0;
    let mut noted_ambiguous = false;

    while pc + (count * 2) + 1 < span_end && count < ctx.settings.addresses_per_line.max(1) {
        let current_pc_start = pc + (count * 2);

        if ctx.block_types.get(current_pc_start) != Some(&BlockType::Address)
            || ctx.block_types.get(current_pc_start + 1) != Some(&BlockType::Address)
        {
            break;
        }
        if count > 0 && ctx.breaks_data_group_at_offset(current_pc_start) {
            break;
        }
        if ctx.is_virtual_splitter_at_offset(current_pc_start + 1) {
            break;
        }

        if let (Some(&low), Some(&high)) = (
            ctx.data.get(current_pc_start),
            ctx.data.get(current_pc_start + 1),
        ) {
            let val = u16::from(high) << 8 | u16::from(low);
            let target_addr = Addr(val);
            let site_loc = Location::Offset(current_pc_start);

            bytes.push(low);
            bytes.push(high);

            let resolved = resolve_target_symbol(
                site_loc,
                None,
                &ctx.resolve_target_for_site(site_loc, target_addr),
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
                OffsetParentheses::Bare,
                |base| formatter.format_address(base),
            );
            if resolved.is_ambiguous_without_override {
                if !noted_ambiguous {
                    if !side_comment.is_empty() {
                        side_comment.push_str("; ");
                    }
                    side_comment.push_str("ambiguous overlay");
                    noted_ambiguous = true;
                }
            } else if let Some(target_comment) = resolved
                .effective_loc
                .and_then(|eff| ctx.target_comment_at(eff))
                .or_else(|| {
                    resolved
                        .sym
                        .and_then(|s| ctx.target_comment_for_base(s.base))
                })
            {
                if !side_comment.is_empty() {
                    side_comment.push_str("; ");
                }
                side_comment.push_str(target_comment);
            }
            let operand = resolved
                .label
                .unwrap_or_else(|| formatter.format_address(target_addr));
            operands.push(operand);

            count += 1;
        } else {
            break;
        }
    }

    if count > 0 {
        DisassembledChunk {
            bytes_consumed: count * 2,
            lines: vec![DisassemblyLine {
                address,
                bytes,
                mnemonic: formatter.word_directive().to_string(),
                operand: operands.join(", "),
                comment: side_comment,
                line_comment,
                label: label_name,
                opcode: None,
                show_bytes: false,
                // Preserve `None` on `.word` lines (`target_address` is reserved for control-flow
                // branch/jump arrows and single-target instructions).
                target_address: None,
                external_label_address: None,
                is_collapsed: false,
                kind: DisassemblyLineKind::Instruction,
                file_offset: Some(pc),
                region_id,
            }],
        }
    } else {
        disassemble_partial_data(
            ctx,
            pc,
            formatter,
            label_name,
            &side_comment,
            line_comment,
            "Address",
        )
    }
}

/// Converts formatted text directives into [`DisassemblyLine`] items, attaching `bytes`
/// (and `file_offset`) to every byte-emitting directive row and attaching `label_name`,
/// `side_comment`, and `line_comment` to the first byte-emitting directive row.
#[allow(clippy::too_many_arguments)]
fn build_text_disassembly_lines(
    address: Addr,
    file_offset: usize,
    region_id: Option<RegionId>,
    all_bytes: &[u8],
    formatted_lines: Vec<(String, String, bool)>,
    label_name: Option<&str>,
    side_comment: &str,
    line_comment: Option<&str>,
) -> Vec<DisassemblyLine> {
    let first_byte_line_index = formatted_lines
        .iter()
        .position(|(_, _, has_bytes)| *has_bytes)
        .unwrap_or(0);

    let mut disassembly_lines = Vec::with_capacity(formatted_lines.len());
    for (i, (mnemonic, operand, has_bytes)) in formatted_lines.into_iter().enumerate() {
        let line_bytes = if has_bytes {
            all_bytes.to_vec()
        } else {
            Vec::new()
        };
        let (line_label, line_side_comment, line_line_comment) = if i == first_byte_line_index {
            (
                label_name.map(str::to_string),
                side_comment.to_string(),
                line_comment.map(str::to_string),
            )
        } else {
            (None, String::new(), None)
        };

        disassembly_lines.push(DisassemblyLine {
            address,
            bytes: line_bytes,
            mnemonic,
            operand,
            comment: line_side_comment,
            line_comment: line_line_comment,
            label: line_label,
            opcode: None,
            show_bytes: false,
            target_address: None,
            external_label_address: None,
            is_collapsed: false,
            kind: DisassemblyLineKind::Instruction,
            file_offset: if has_bytes { Some(file_offset) } else { None },
            region_id,
        });
    }
    disassembly_lines
}

/// Disassembles PETSCII text blocks (`BlockType::PetsciiText`).
#[must_use]
pub fn disassemble_petscii(
    ctx: &DisassemblyContext<'_>,
    args: HandleArgs<'_>,
) -> DisassembledChunk {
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

    let span_bounds = ctx.address_map.span_bounds_at(pc, ctx.data.len());
    let mut fragments = Vec::new();
    let mut current_literal = String::new();
    let mut count = 0;

    while pc + count < span_bounds.end && count < ctx.settings.text_char_limit.max(1) {
        let current_pc = pc + count;

        if ctx.block_types.get(current_pc) != Some(&BlockType::PetsciiText) {
            break;
        }
        if count > 0 && ctx.breaks_data_group_at_offset(current_pc) {
            break;
        }

        if let Some(&b) = ctx.data.get(current_pc) {
            if (0x20..=0x7E).contains(&b) {
                current_literal.push(b as char);
            } else {
                if !current_literal.is_empty() {
                    fragments.push(TextFragment::Text(current_literal.clone()));
                    current_literal.clear();
                }
                fragments.push(TextFragment::Byte(b));
            }
            count += 1;
        } else {
            break;
        }
    }

    if !current_literal.is_empty() {
        fragments.push(TextFragment::Text(current_literal));
    }

    let scope_boundary_at = |off: usize| {
        formatter.supports_scopes()
            && (ctx.annotations.is_scope_start(off) || ctx.scope_ends.contains(&off))
    };
    let is_start = pc == span_bounds.start
        || pc.checked_sub(1).and_then(|prev| ctx.block_types.get(prev))
            != Some(&BlockType::PetsciiText)
        || scope_boundary_at(pc);
    let next_pc = pc + count;
    let is_end = next_pc >= span_bounds.end
        || ctx.block_types.get(next_pc) != Some(&BlockType::PetsciiText)
        || scope_boundary_at(next_pc);

    if count > 0 {
        let formatted_lines = formatter.format_text(&fragments, is_start, is_end);
        let all_bytes = ctx.data.get(pc..pc + count).unwrap_or(&[]);
        DisassembledChunk {
            bytes_consumed: count,
            lines: build_text_disassembly_lines(
                address,
                pc,
                region_id,
                all_bytes,
                formatted_lines,
                label_name.as_deref(),
                &side_comment,
                line_comment.as_deref(),
            ),
        }
    } else {
        disassemble_partial_data(
            ctx,
            pc,
            formatter,
            label_name,
            &side_comment,
            line_comment,
            "Text",
        )
    }
}

/// Disassembles screen-code text blocks (`BlockType::ScreencodeText`).
#[must_use]
pub fn disassemble_screencode(
    ctx: &DisassemblyContext<'_>,
    args: HandleArgs<'_>,
) -> DisassembledChunk {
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

    let span_bounds = ctx.address_map.span_bounds_at(pc, ctx.data.len());
    let mut fragments = Vec::new();
    let mut current_literal = String::new();
    let mut count = 0;

    while pc + count < span_bounds.end && count < ctx.settings.text_char_limit.max(1) {
        let current_pc = pc + count;

        if ctx.block_types.get(current_pc) != Some(&BlockType::ScreencodeText) {
            break;
        }
        if count > 0 && ctx.breaks_data_group_at_offset(current_pc) {
            break;
        }

        if let Some(&b) = ctx.data.get(current_pc) {
            let threshold = formatter.screencode_byte_threshold();
            if b >= threshold {
                if !current_literal.is_empty() {
                    fragments.push(TextFragment::Text(current_literal.clone()));
                    current_literal.clear();
                }
                fragments.push(TextFragment::Byte(b));
                count += 1;
                continue;
            }

            let ascii = if b < 0x20 {
                b + 0x40
            } else if b < 0x40 {
                b
            } else {
                b.saturating_add(0x20)
            };

            if (0x20..=0x7E).contains(&ascii) {
                current_literal.push(ascii as char);
            } else {
                if !current_literal.is_empty() {
                    fragments.push(TextFragment::Text(current_literal.clone()));
                    current_literal.clear();
                }
                fragments.push(TextFragment::Byte(b));
            }

            count += 1;
        } else {
            break;
        }
    }

    if !current_literal.is_empty() {
        fragments.push(TextFragment::Text(current_literal));
    }

    let scope_boundary_at = |off: usize| {
        formatter.supports_scopes()
            && (ctx.annotations.is_scope_start(off) || ctx.scope_ends.contains(&off))
    };
    let is_start = pc == span_bounds.start
        || pc.checked_sub(1).and_then(|prev| ctx.block_types.get(prev))
            != Some(&BlockType::ScreencodeText)
        || scope_boundary_at(pc);
    let next_pc = pc + count;
    let is_end = next_pc >= span_bounds.end
        || ctx.block_types.get(next_pc) != Some(&BlockType::ScreencodeText)
        || scope_boundary_at(next_pc);

    if count > 0 {
        let mut all_formatted_parts = Vec::new();

        if is_start {
            for (m, o) in formatter.format_screencode_pre() {
                all_formatted_parts.push((m, o, false));
            }
        }

        all_formatted_parts.extend(formatter.format_screencode(&fragments));

        if is_end {
            for (m, o) in formatter.format_screencode_post() {
                all_formatted_parts.push((m, o, false));
            }
        }

        let all_bytes = ctx.data.get(pc..pc + count).unwrap_or(&[]);
        DisassembledChunk {
            bytes_consumed: count,
            lines: build_text_disassembly_lines(
                address,
                pc,
                region_id,
                all_bytes,
                all_formatted_parts,
                label_name.as_deref(),
                &side_comment,
                line_comment.as_deref(),
            ),
        }
    } else {
        disassemble_partial_data(
            ctx,
            pc,
            formatter,
            label_name,
            &side_comment,
            line_comment,
            "Screencode",
        )
    }
}

/// Disassembles external file include blocks (`BlockType::ExternalFile`).
#[must_use]
pub fn disassemble_external_file(
    ctx: &DisassemblyContext<'_>,
    args: HandleArgs<'_>,
) -> DisassembledChunk {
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

    let span_end = ctx.address_map.span_end_at(pc, ctx.data.len());
    let mut bytes = Vec::new();
    let mut operands = Vec::new();
    let mut count = 0;

    let max_per_line = ctx.settings.bytes_per_line.max(1);
    while pc + count < span_end && count < max_per_line {
        let current_pc = pc + count;

        if ctx.block_types.get(current_pc) != Some(&BlockType::ExternalFile) {
            break;
        }
        if count > 0 && ctx.breaks_data_group_at_offset(current_pc) {
            break;
        }

        if let Some(&b) = ctx.data.get(current_pc) {
            bytes.push(b);
            operands.push(formatter.format_byte(b));
            count += 1;
        } else {
            break;
        }
    }

    DisassembledChunk {
        bytes_consumed: count,
        lines: vec![DisassemblyLine {
            address,
            bytes,
            mnemonic: formatter.byte_directive().to_string(),
            operand: operands.join(", "),
            comment: side_comment,
            line_comment,
            label: label_name,
            opcode: None,
            show_bytes: false,
            target_address: None,
            external_label_address: None,
            is_collapsed: false,
            kind: DisassemblyLineKind::Instruction,
            file_offset: Some(pc),
            region_id,
        }],
    }
}

/// Emits a fallback single-byte directive (or out-of-bounds error marker) for incomplete data blocks.
#[must_use]
pub fn disassemble_partial_data(
    ctx: &DisassemblyContext<'_>,
    pc: usize,
    formatter: &dyn Formatter,
    label_name: Option<String>,
    side_comment: &str,
    line_comment: Option<String>,
    type_name: &str,
) -> DisassembledChunk {
    let address = ctx
        .address_map
        .offset_to_addr(pc)
        .unwrap_or_else(|| ctx.address_map.physical_addr(pc));
    let region_id = ctx.address_map.region_at_offset(pc).map(|r| r.id);

    if let Some(&b) = ctx.data.get(pc) {
        let mut side_comment_final = format!("Partial {type_name}");
        if !side_comment.is_empty() {
            side_comment_final = format!("{side_comment}; {side_comment_final}");
        }
        DisassembledChunk {
            bytes_consumed: 1,
            lines: vec![DisassemblyLine {
                address,
                bytes: vec![b],
                mnemonic: formatter.byte_directive().to_string(),
                operand: formatter.format_byte(b),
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
    } else {
        DisassembledChunk {
            bytes_consumed: 0,
            lines: vec![DisassemblyLine {
                address,
                bytes: vec![],
                mnemonic: "???".to_string(),
                operand: String::new(),
                comment: "Error: Out of bounds".to_string(),
                line_comment: None,
                label: None,
                opcode: None,
                show_bytes: true,
                target_address: None,
                external_label_address: None,
                is_collapsed: false,
                kind: DisassemblyLineKind::Instruction,
                file_offset: None,
                region_id,
            }],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disassembler::Disassembler;
    use crate::state::{
        AddressMap, AnnotationManager, DocumentSettings, EnumDefinition, Label, XRef, XRefKind,
    };
    use std::collections::BTreeMap;
    use std::collections::BTreeSet;
    use std::sync::LazyLock;

    static EMPTY_LABELS: LazyLock<BTreeMap<Location, Vec<Label>>> = LazyLock::new(BTreeMap::new);
    static EMPTY_SPLITTERS: LazyLock<BTreeSet<Location>> = LazyLock::new(BTreeSet::new);
    static EMPTY_ENUMS: LazyLock<BTreeMap<String, EnumDefinition>> = LazyLock::new(BTreeMap::new);
    fn make_fill_ctx<'a>(
        data: &'a [u8],
        block_types: &'a [BlockType],
        cross_refs: &'a BTreeMap<Location, Vec<XRef>>,
        line_comments: &'a BTreeMap<Addr, String>,
        side_comments: &'a BTreeMap<Addr, String>,
        threshold: usize,
    ) -> DisassemblyContext<'a> {
        let settings = DocumentSettings {
            fill_run_threshold: threshold,
            ..Default::default()
        };

        let settings_box: &'static DocumentSettings = Box::leak(Box::new(settings));
        let map_box: &'static AddressMap = Box::leak(Box::new(AddressMap::new(Addr(0xc000))));

        let mut annotations = AnnotationManager::default();
        for (addr, comment) in line_comments {
            annotations.update(map_box.addr_to_location_fallback(*addr, data.len()), |e| {
                e.user_line_comment = Some(comment.clone());
            });
        }
        for (addr, comment) in side_comments {
            annotations.update(map_box.addr_to_location_fallback(*addr, data.len()), |e| {
                e.user_side_comment = Some(comment.clone());
            });
        }
        let annotations_box: &'static AnnotationManager = Box::leak(Box::new(annotations));

        DisassemblyContext {
            data,
            block_types,
            labels: &EMPTY_LABELS,
            address_map: map_box,
            settings: settings_box,
            annotations: annotations_box,
            cross_refs,
            collapsed_blocks: &[],
            splitters: &EMPTY_SPLITTERS,
            scope_ends: annotations_box.scope_ends_set(),
            enums: &EMPTY_ENUMS,
            user_global_enums: &EMPTY_ENUMS,
            builtin_enums: &EMPTY_ENUMS,
        }
    }

    fn empty_map<K, V>() -> BTreeMap<K, V> {
        BTreeMap::new()
    }

    #[test]
    fn test_fill_run_basic() {
        let data = vec![0x00u8; 10];
        let block_types = vec![BlockType::DataByte; 10];

        let m1 = empty_map();
        let m2 = empty_map();
        let m3 = empty_map();
        let ctx = make_fill_ctx(&data, &block_types, &m1, &m2, &m3, 8);
        let lines = Disassembler::new().disassemble_ctx(&ctx);

        assert_eq!(lines.len(), 1, "Expected a single .fill line");
        assert_eq!(lines[0].mnemonic, ".fill");
        assert_eq!(lines[0].operand, "10, $00");
        assert_eq!(lines[0].bytes.len(), 10);
    }

    #[test]
    fn test_fill_run_below_threshold() {
        let data = vec![0xFFu8; 5];
        let block_types = vec![BlockType::DataByte; 5];

        let m1 = empty_map();
        let m2 = empty_map();
        let m3 = empty_map();
        let ctx = make_fill_ctx(&data, &block_types, &m1, &m2, &m3, 8);
        let lines = Disassembler::new().disassemble_ctx(&ctx);

        assert!(lines.iter().all(|l| l.mnemonic == ".byte"));
    }

    #[test]
    fn test_fill_run_interrupted_by_xref() {
        let data = vec![0x00u8; 10];
        let block_types = vec![BlockType::DataByte; 10];
        let mut cross_refs: BTreeMap<Location, Vec<XRef>> = BTreeMap::new();
        cross_refs.insert(
            Location::Offset(5),
            vec![XRef::new(Addr(0xd000), XRefKind::Read)],
        );

        let m1 = empty_map();
        let m2 = empty_map();
        let ctx = make_fill_ctx(&data, &block_types, &cross_refs, &m1, &m2, 8);
        let lines = Disassembler::new().disassemble_ctx(&ctx);

        assert!(
            lines.iter().all(|l| l.mnemonic == ".byte"),
            "Cross-ref should prevent fill: got {:?}",
            lines.iter().map(|l| &l.mnemonic).collect::<Vec<_>>()
        );
    }

    #[test]
    fn test_fill_run_interrupted_by_line_comment() {
        let data = vec![0x00u8; 10];
        let block_types = vec![BlockType::DataByte; 10];
        let mut line_comments: BTreeMap<Addr, String> = BTreeMap::new();
        line_comments.insert(Addr(0xc005), "; padding end".to_string());

        let m1 = empty_map();
        let m2 = empty_map();
        let ctx = make_fill_ctx(&data, &block_types, &m1, &line_comments, &m2, 8);
        let lines = Disassembler::new().disassemble_ctx(&ctx);

        assert!(
            lines.iter().all(|l| l.mnemonic == ".byte"),
            "Line-comment should prevent fill: got {:?}",
            lines.iter().map(|l| &l.mnemonic).collect::<Vec<_>>()
        );
    }

    #[test]
    fn test_fill_run_interrupted_by_side_comment() {
        let data = vec![0x00u8; 10];
        let block_types = vec![BlockType::DataByte; 10];
        let mut side_comments: BTreeMap<Addr, String> = BTreeMap::new();
        side_comments.insert(Addr(0xc005), "note".to_string());

        let m1 = empty_map();
        let m2 = empty_map();
        let ctx = make_fill_ctx(&data, &block_types, &m1, &m2, &side_comments, 8);
        let lines = Disassembler::new().disassemble_ctx(&ctx);

        assert!(
            lines.iter().all(|l| l.mnemonic == ".byte"),
            "Side-comment should prevent fill: got {:?}",
            lines.iter().map(|l| &l.mnemonic).collect::<Vec<_>>()
        );
    }

    fn make_side_comment_ctx<'a>(
        data: &'a [u8],
        block_types: &'a [BlockType],
        side_comments: &'a BTreeMap<Addr, String>,
    ) -> DisassemblyContext<'a> {
        static EMPTY_XREFS: LazyLock<BTreeMap<Location, Vec<XRef>>> = LazyLock::new(BTreeMap::new);
        static EMPTY_LINE: LazyLock<BTreeMap<Addr, String>> = LazyLock::new(BTreeMap::new);
        make_fill_ctx(
            data,
            block_types,
            &EMPTY_XREFS,
            &EMPTY_LINE,
            side_comments,
            0,
        )
    }

    #[test]
    fn test_side_comment_groups_data_bytes() {
        let data: Vec<u8> = (0x00..=0x07).collect();
        let block_types = vec![BlockType::DataByte; 8];
        let mut side_comments: BTreeMap<Addr, String> = BTreeMap::new();
        side_comments.insert(Addr(0xc000), "comment 0".to_string());
        side_comments.insert(Addr(0xc004), "comment 1".to_string());
        side_comments.insert(Addr(0xc005), "comment 2".to_string());

        let ctx = make_side_comment_ctx(&data, &block_types, &side_comments);
        let lines = Disassembler::new().disassemble_ctx(&ctx);

        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0].bytes, vec![0x00, 0x01, 0x02, 0x03]);
        assert_eq!(lines[0].comment, "comment 0");
        assert_eq!(lines[1].bytes, vec![0x04]);
        assert_eq!(lines[1].comment, "comment 1");
        assert_eq!(lines[2].bytes, vec![0x05, 0x06, 0x07]);
        assert_eq!(lines[2].comment, "comment 2");
    }

    #[test]
    fn test_side_comment_on_last_byte() {
        let data = vec![0x0Au8, 0x0B, 0x0C];
        let block_types = vec![BlockType::DataByte; 3];
        let mut side_comments: BTreeMap<Addr, String> = BTreeMap::new();
        side_comments.insert(Addr(0xc002), "last".to_string());

        let ctx = make_side_comment_ctx(&data, &block_types, &side_comments);
        let lines = Disassembler::new().disassemble_ctx(&ctx);

        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].bytes, vec![0x0A, 0x0B]);
        assert!(lines[0].comment.is_empty());
        assert_eq!(lines[1].bytes, vec![0x0C]);
        assert_eq!(lines[1].comment, "last");
    }

    #[test]
    fn test_side_comment_every_byte_commented() {
        let data = vec![0xAAu8, 0xBB, 0xCC];
        let block_types = vec![BlockType::DataByte; 3];
        let mut side_comments: BTreeMap<Addr, String> = BTreeMap::new();
        side_comments.insert(Addr(0xc000), "a".to_string());
        side_comments.insert(Addr(0xc001), "b".to_string());
        side_comments.insert(Addr(0xc002), "c".to_string());

        let ctx = make_side_comment_ctx(&data, &block_types, &side_comments);
        let lines = Disassembler::new().disassemble_ctx(&ctx);

        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0].bytes, vec![0xAA]);
        assert_eq!(lines[0].comment, "a");
        assert_eq!(lines[1].bytes, vec![0xBB]);
        assert_eq!(lines[1].comment, "b");
        assert_eq!(lines[2].bytes, vec![0xCC]);
        assert_eq!(lines[2].comment, "c");
    }

    #[test]
    fn test_side_comment_none_still_groups() {
        let data: Vec<u8> = (0..6).collect();
        let block_types = vec![BlockType::DataByte; 6];
        let side_comments: BTreeMap<Addr, String> = BTreeMap::new();

        let mut ctx = make_side_comment_ctx(&data, &block_types, &side_comments);
        let settings = DocumentSettings {
            bytes_per_line: 8,
            fill_run_threshold: 0,
            ..Default::default()
        };
        let settings_box: &'static DocumentSettings = Box::leak(Box::new(settings));
        ctx.settings = settings_box;

        let lines = Disassembler::new().disassemble_ctx(&ctx);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].bytes.len(), 6);
        assert!(lines[0].comment.is_empty());
    }

    #[test]
    fn test_side_comment_data_word() {
        let data: Vec<u8> = (0..8).collect();
        let block_types = vec![BlockType::DataWord; 8];
        let mut side_comments: BTreeMap<Addr, String> = BTreeMap::new();
        side_comments.insert(Addr(0xc000), "comment w0".to_string());
        side_comments.insert(Addr(0xc004), "comment w2".to_string());

        let ctx = make_side_comment_ctx(&data, &block_types, &side_comments);
        let lines = Disassembler::new().disassemble_ctx(&ctx);

        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].bytes, vec![0x00, 0x01, 0x02, 0x03]);
        assert_eq!(lines[0].comment, "comment w0");
        assert_eq!(lines[1].bytes, vec![0x04, 0x05, 0x06, 0x07]);
        assert_eq!(lines[1].comment, "comment w2");
    }

    #[test]
    fn test_side_comment_data_word_every_word_commented() {
        let data = vec![0x00u8, 0x01, 0x02, 0x03];
        let block_types = vec![BlockType::DataWord; 4];
        let mut side_comments: BTreeMap<Addr, String> = BTreeMap::new();
        side_comments.insert(Addr(0xc000), "first".to_string());
        side_comments.insert(Addr(0xc002), "second".to_string());

        let ctx = make_side_comment_ctx(&data, &block_types, &side_comments);
        let lines = Disassembler::new().disassemble_ctx(&ctx);

        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].bytes, vec![0x00, 0x01]);
        assert_eq!(lines[0].comment, "first");
        assert_eq!(lines[1].bytes, vec![0x02, 0x03]);
        assert_eq!(lines[1].comment, "second");
    }

    #[test]
    fn test_zero_addresses_per_line_and_text_char_limit_clamp_to_one() {
        use crate::state::AppState;

        for (block_type, data, expected_mnemonic) in [
            (BlockType::DataWord, vec![0x34, 0x12], ".word"),
            (BlockType::Address, vec![0x34, 0x12], ".word"),
            (BlockType::PetsciiText, b"HI".to_vec(), ".text"),
            (BlockType::ScreencodeText, vec![0x08, 0x09], ".text"),
        ] {
            let mut state = AppState::new();
            state.load_binary(Addr(0x1000), data).expect("load fixture");
            state.settings.addresses_per_line = 0;
            state.settings.text_char_limit = 0;
            state.block_types = vec![block_type; state.raw_data.len()];
            state.disassemble();

            assert!(
                state
                    .disassembly
                    .iter()
                    .any(|line| line.mnemonic == expected_mnemonic),
                "block type {block_type:?} must emit {expected_mnemonic} when limit is 0 (got {:?})",
                state
                    .disassembly
                    .iter()
                    .map(|l| &l.mnemonic)
                    .collect::<Vec<_>>()
            );
            assert!(
                !state
                    .disassembly
                    .iter()
                    .any(|line| line.comment.contains("Partial")),
                "block type {block_type:?} must not degrade to Partial .byte when limit is 0"
            );
        }
    }
}
