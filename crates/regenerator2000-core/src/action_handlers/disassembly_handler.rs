//! Disassembly domain action handler for block types, labels, symbolic offsets (`o`, `+`/`=`, `-`),
//! comments, scopes, immediate operand packing, bookmarks, and auto-analysis.

use super::{ActionContext, CoreError, DomainActionHandler};
use crate::analyzer;
use crate::assets;
use crate::commands::Command;
use crate::cpu::AddressingMode;
use crate::disassembler::symbols;
use crate::disassembler::{DisassemblyLine, DisassemblyLineKind, resolve_label};
use crate::event::{CoreEvent, DialogType};
use crate::navigation::{
    active_pane_byte_offset_range, line_byte_offset_range, slice_byte_offset_range,
};
use crate::state::actions::AppAction;
use crate::state::app_state::SymbolicBaseCache;
use crate::state::types::CommentKind;
use crate::state::{
    AddScopeCommand, Addr, AddressMapError, AddressRegion, AppState, BlockItem, BlockType,
    ExternalSpace, ImmediateFormat, LabelKind, LabelLocality, LabelType, Location,
    OffsetAddressing, OffsetRadix, OffsetSpan, OperandTargetSite, RegionId, RegionKind,
    ResolutionTarget, ScopeLabelUpdate, SymbolicOffset, SymbolicOffsetBase, SymbolicOffsetUpdate,
    TargetSpace, UpdateScopeCommand,
};
use crate::view_state::ActivePane;
use std::collections::BTreeMap;
use std::ops::Range;

/// Handler for disassembly manipulation actions.
#[derive(Debug, Default)]
pub struct DisassemblyActionHandler;

impl DisassemblyActionHandler {
    /// Creates a new [`DisassemblyActionHandler`].
    #[must_use]
    pub fn new() -> Self {
        Self
    }
}

/// Opens the side or line comment dialog when the cursor sits on a binary row (including
/// non-addressable bytes), an equate, or — for `CommentKind::Line` — a lexical scope header
/// line (`.block`, `.proc`, or `{`).
fn handle_comment_dialog(ctx: &mut ActionContext<'_>, kind: CommentKind) {
    let Some(line) = ctx.state.disassembly.get(ctx.view.cursor_index) else {
        return;
    };
    let loc = if kind == CommentKind::Line
        && let Some(scope_start) = ctx.state.scope_start_header_offset(ctx.view.cursor_index)
    {
        Location::Offset(scope_start)
    } else {
        if (line.file_offset.is_none() && line.external_label_address.is_none())
            || matches!(
                line.kind,
                DisassemblyLineKind::RegionStart(_)
                    | DisassemblyLineKind::RegionEnd(_)
                    | DisassemblyLineKind::PreLabel(_)
                    | DisassemblyLineKind::HeaderComment
            )
        {
            return;
        }
        ctx.state.line_location(line)
    };
    let address = if ctx.state.is_line_non_addressable(line) {
        line.file_offset
            .map_or(line.address, |off| ctx.state.address_map.physical_addr(off))
    } else {
        line.address
    };
    let current = ctx.state.annotations.get(loc).and_then(|e| match kind {
        CommentKind::Side => e.user_side_comment.clone(),
        CommentKind::Line => e.user_line_comment.clone(),
    });
    let kind_label = match kind {
        CommentKind::Side => "Side",
        CommentKind::Line => "Line",
    };
    ctx.events
        .push(CoreEvent::DialogRequested(DialogType::Comment {
            address,
            location: loc,
            current,
            kind,
        }));
    ctx.events.push(CoreEvent::StatusMessage(format!(
        "Edit {kind_label} Comment at ${address:04X}"
    )));
}

/// Applies `new_type` to the active selection or focused item in the active pane.
///
/// Supports `Disassembly`, `HexDump`, `Sprites`, `Charset`, `Bitmap`, and `Blocks` views.
fn apply_block_type(ctx: &mut ActionContext<'_>, new_type: BlockType) {
    let selected_range = match ctx.view.active_pane {
        ActivePane::Disassembly => {
            // Support both persistent visual mode (`Shift+V`) and `Shift+Arrow` range selection.
            if ctx.view.is_visual_mode || ctx.view.selection_start.is_some() {
                let start_idx = ctx.view.selection_start.unwrap_or(ctx.view.cursor_index);
                let end_idx = ctx.view.cursor_index;
                let (min_idx, max_idx) = (start_idx.min(end_idx), start_idx.max(end_idx));

                ctx.state
                    .disassembly
                    .get(min_idx..=max_idx)
                    .and_then(|slice| slice_byte_offset_range(ctx.state, slice))
            } else {
                ctx.state
                    .disassembly
                    .get(ctx.view.cursor_index)
                    .and_then(|line| line_byte_offset_range(ctx.state, line))
            }
        }
        ActivePane::HexDump | ActivePane::Sprites | ActivePane::Charset | ActivePane::Bitmap => {
            // Use shared pane byte-range math for both single-item focus and active selections.
            active_pane_byte_offset_range(ctx.state, ctx.view)
        }
        ActivePane::Blocks => {
            let blocks = ctx.state.blocks_view_items();
            let idx = ctx.view.blocks_selected_index.unwrap_or(0);
            if let Some(&BlockItem::Block {
                file_start,
                file_end,
                ..
            }) = blocks.get(idx)
            {
                (file_start <= file_end && file_end < ctx.state.raw_data.len())
                    .then_some(file_start..(file_end + 1))
            } else {
                None
            }
        }
        ActivePane::Debugger => None,
    };

    let Some(range) = selected_range else {
        return;
    };

    // Check even-byte alignment before `clear_all_selections` so failed conversions keep the selection.
    if matches!(
        new_type,
        BlockType::LoHiAddress | BlockType::HiLoAddress | BlockType::LoHiWord | BlockType::HiLoWord
    ) && range.len() % 2 != 0
    {
        ctx.events.push(CoreEvent::StatusMessage(
            "Address/Word block requires even number of bytes".to_string(),
        ));
        return;
    }

    let Some(old_types) = ctx
        .state
        .block_types
        .get(range.clone())
        .map(<[BlockType]>::to_vec)
    else {
        return;
    };
    let cmd1 = Command::SetBlockType {
        range,
        new_type,
        old_types,
    };

    ctx.preserve_cursor(|c| {
        c.state.apply_block_command_with_analysis(cmd1);
        // Clear visual mode and every pane selection anchor after conversion.
        c.view.clear_all_selections();
    });

    ctx.events.push(CoreEvent::StatusMessage(format!(
        "Set block type to {new_type:?}"
    )));
    ctx.events.push(CoreEvent::StateChanged);
    ctx.events.push(CoreEvent::ViewChanged);
}

/// Returns `true` if `line` represents addressable binary content that can anchor a lexical scope.
fn is_scope_content_line(state: &AppState, line: &DisassemblyLine) -> bool {
    line.external_label_address.is_none()
        && line.file_offset.is_some()
        && !state.is_line_non_addressable(line)
        && (!line.bytes.is_empty() || line.is_collapsed)
}

/// Creates a lexical scope for the active selection or the subroutine at the cursor.
fn handle_add_scope(ctx: &mut ActionContext<'_>) {
    // Support both persistent visual mode (`Shift+V`) and `Shift+Arrow` range selection.
    let scope_range = if ctx.view.is_visual_mode || ctx.view.selection_start.is_some() {
        let start_idx = ctx.view.selection_start.unwrap_or(ctx.view.cursor_index);
        let end_idx = ctx.view.cursor_index;
        let (min_idx, max_idx) = (start_idx.min(end_idx), start_idx.max(end_idx));

        ctx.state
            .disassembly
            .get(min_idx..=max_idx)
            .and_then(|slice| {
                let start = slice
                    .iter()
                    .find(|l| is_scope_content_line(ctx.state, l))
                    .and_then(|l| l.file_offset)?;
                let end = slice
                    .iter()
                    .rev()
                    .find(|l| is_scope_content_line(ctx.state, l))
                    .and_then(|l| l.file_offset)?;
                (start <= end).then_some((start, end))
            })
    } else {
        if let Some(scope_span) = active_scope_at_cursor(ctx) {
            let start_addr = ctx
                .state
                .address_map
                .offset_to_addr(scope_span.start)
                .unwrap_or_else(|| ctx.state.address_map.physical_addr(scope_span.start));
            let end_addr = ctx
                .state
                .address_map
                .offset_to_addr(scope_span.end)
                .unwrap_or_else(|| ctx.state.address_map.physical_addr(scope_span.end));
            let initial_label = ctx
                .state
                .labels
                .get(&Location::Offset(scope_span.start))
                .and_then(|labels| labels.first())
                .map(|l| l.name.clone())
                .unwrap_or_default();
            ctx.events
                .push(CoreEvent::DialogRequested(DialogType::Scope {
                    start_offset: scope_span.start,
                    start_addr,
                    end_addr,
                    initial_label,
                }));
            ctx.events
                .push(CoreEvent::StatusMessage("Edit Routine (Scope)".to_string()));
            return;
        }
        let Some(line) = ctx.state.disassembly.get(ctx.view.cursor_index) else {
            return;
        };
        if !is_scope_content_line(ctx.state, line) {
            return;
        }
        let Some(start_off) = line.file_offset else {
            return;
        };

        let start_region = ctx
            .state
            .address_map
            .region_at_offset(start_off)
            .map(|r| r.id);
        let mut end_off = start_off;
        for cand in &ctx.state.disassembly[ctx.view.cursor_index..] {
            let Some(cand_off) = cand.file_offset else {
                continue;
            };
            if ctx.state.is_line_non_addressable(cand) {
                break;
            }
            if ctx
                .state
                .address_map
                .region_at_offset(cand_off)
                .map(|r| r.id)
                != start_region
            {
                break;
            }
            if cand_off > start_off
                && let Some(op) = &cand.opcode
                && matches!(op.mnemonic, "RTS" | "RTI" | "JMP")
            {
                end_off = cand_off;
                break;
            }
        }
        Some((start_off, end_off))
    };

    if let Some((start_off, end_off)) = scope_range {
        let AddScopeCommand {
            command: cmd,
            start_addr,
            end_addr,
        } = match ctx.state.create_add_scope_command(start_off, end_off) {
            Ok(res) => res,
            Err(msg) => {
                ctx.events.push(CoreEvent::StatusMessage(msg));
                return;
            }
        };

        ctx.preserve_cursor(|c| {
            c.state.apply_command_with_analysis(cmd);
            c.view.clear_all_selections();
        });

        ctx.events.push(CoreEvent::StatusMessage(format!(
            "Added scope from ${:04X} to ${:04X}",
            start_addr.0, end_addr.0
        )));
        ctx.events.push(CoreEvent::StateChanged);
        ctx.events.push(CoreEvent::ViewChanged);
    }
}

/// Returns the inclusive [`OffsetSpan`] of the lexical scope containing the cursor, if any.
#[must_use]
fn active_scope_at_cursor(ctx: &ActionContext<'_>) -> Option<OffsetSpan> {
    ctx.state
        .scope_for_disassembly_index(ctx.view.cursor_index)
        .and_then(|start| {
            ctx.state
                .annotations
                .scopes()
                .get(&start)
                .map(|&end| OffsetSpan { start, end })
        })
        .or_else(|| {
            ctx.state
                .disassembly
                .get(ctx.view.cursor_index)
                .and_then(|line| line.file_offset)
                .and_then(|off| ctx.state.enclosing_scope_for_offset(off))
        })
}

/// Expands or shrinks the end boundary of the active scope by one disassembly content line.
fn handle_nudge_scope_boundary(ctx: &mut ActionContext<'_>, expand: bool) {
    let Some(scope_span) = active_scope_at_cursor(ctx) else {
        ctx.events.push(CoreEvent::StatusMessage(
            "Cursor is not inside an active scope".to_string(),
        ));
        return;
    };
    let (start_off, end_off) = (scope_span.start, scope_span.end);

    let Some(end_idx) = ctx.state.line_index_containing_offset(end_off) else {
        return;
    };

    let target_line_idx = if expand {
        (end_idx + 1..ctx.state.disassembly.len()).find(|&i| {
            let line = &ctx.state.disassembly[i];
            is_scope_content_line(ctx.state, line)
        })
    } else {
        (0..end_idx).rev().find(|&i| {
            let line = &ctx.state.disassembly[i];
            is_scope_content_line(ctx.state, line)
        })
    };
    let Some(target_line_idx) = target_line_idx else {
        return;
    };

    let target_line = &ctx.state.disassembly[target_line_idx];
    let Some(new_end_off) = line_byte_offset_range(ctx.state, target_line)
        .map(|r| r.end.saturating_sub(1))
        .or(target_line.file_offset)
    else {
        return;
    };
    if new_end_off < start_off || new_end_off == end_off {
        return;
    }

    if new_end_off
        >= ctx
            .state
            .address_map
            .span_end_at(start_off, ctx.state.raw_data.len())
        || ctx.state.address_map.offset_to_addr(new_end_off).is_none()
    {
        ctx.events.push(CoreEvent::StatusMessage(
            "Cannot expand scope across Address Region boundary".to_string(),
        ));
        return;
    }

    let other_overlap = ctx
        .state
        .annotations
        .scopes()
        .iter()
        .any(|(&s, &e)| s != start_off && !(new_end_off < s || start_off > e));

    if other_overlap {
        ctx.events.push(CoreEvent::StatusMessage(
            "Cannot expand scope: overlaps with adjacent scope".to_string(),
        ));
        return;
    }

    let new_end_addr = ctx
        .state
        .address_map
        .offset_to_addr(new_end_off)
        .unwrap_or_else(|| ctx.state.address_map.physical_addr(new_end_off));
    let cmd_scope = Command::AddScope {
        start: start_off,
        end: new_end_off,
        old_end: Some(end_off),
    };

    ctx.preserve_cursor(|c| {
        c.state.apply_command_with_analysis(cmd_scope);
    });

    ctx.events.push(CoreEvent::StatusMessage(format!(
        "Scope end updated to ${:04X}",
        new_end_addr.0
    )));
    ctx.events.push(CoreEvent::StateChanged);
    ctx.events.push(CoreEvent::ViewChanged);
}

/// Removes the lexical scope that contains the current cursor line or offset.
fn handle_remove_scope(ctx: &mut ActionContext<'_>) {
    if let Some(scope_span) = active_scope_at_cursor(ctx) {
        let (start_off, end_off) = (scope_span.start, scope_span.end);
        let start_addr = ctx
            .state
            .address_map
            .offset_to_addr(start_off)
            .unwrap_or_else(|| ctx.state.address_map.physical_addr(start_off));
        let cmd_scope = Command::RemoveScope {
            start: start_off,
            old_end: end_off,
        };

        ctx.preserve_cursor(|c| {
            c.state.apply_command_with_analysis(cmd_scope);
        });

        ctx.events.push(CoreEvent::StatusMessage(format!(
            "Removed scope at ${:04X}",
            start_addr.0
        )));
        ctx.events.push(CoreEvent::StateChanged);
        ctx.events.push(CoreEvent::ViewChanged);
    } else {
        ctx.events.push(CoreEvent::StatusMessage(
            "No scope to remove at cursor".to_string(),
        ));
    }
}

/// Validates and atomically applies bounds and start-label updates to an existing scope.
fn handle_update_scope(
    ctx: &mut ActionContext<'_>,
    old_start: usize,
    new_start: usize,
    new_end: usize,
    label_update: &ScopeLabelUpdate,
) {
    match ctx
        .state
        .create_update_scope_command(old_start, new_start, new_end, label_update)
    {
        Ok(UpdateScopeCommand {
            command: Some(cmd),
            start_addr,
            end_addr,
        }) => {
            ctx.preserve_cursor(|c| {
                c.state.apply_command_with_analysis(cmd);
            });
            ctx.events.push(CoreEvent::StatusMessage(format!(
                "Updated scope ${:04X}-${:04X}",
                start_addr.0, end_addr.0
            )));
            ctx.events.push(CoreEvent::StateChanged);
            ctx.events.push(CoreEvent::ViewChanged);
        }
        Ok(UpdateScopeCommand { command: None, .. }) => {
            ctx.events
                .push(CoreEvent::StatusMessage("Ready".to_string()));
        }
        Err(msg) => {
            ctx.events.push(CoreEvent::StatusMessage(msg));
        }
    }
}

/// Applies or clears a user label or Tier 2 symbolic offset expression at `location`.
fn handle_apply_label(
    ctx: &mut ActionContext<'_>,
    location: Location,
    address: Addr,
    name: &str,
    is_local: bool,
) {
    let trimmed = name.trim();
    let site_loc = ctx
        .state
        .disassembly
        .get(ctx.view.cursor_index)
        .and_then(|l| l.file_offset)
        .map(Location::Offset);

    let mut outcome: Result<Option<SymbolicOffset>, String> = Ok(None);
    ctx.preserve_cursor(|c| {
        outcome = c.state.apply_user_label_or_address_offset_at(
            location,
            address,
            trimmed,
            LabelLocality::from_local(is_local),
            site_loc,
        );
    });

    match outcome {
        Ok(Some(sym)) => {
            let expr = ctx.state.format_symbolic_offset_at(
                sym,
                site_loc,
                OffsetAddressing::for_address(address),
            );
            ctx.events.push(CoreEvent::StatusMessage(format!(
                "Applied symbolic offset '{expr}' to ${address:04X}"
            )));
            ctx.events.push(CoreEvent::StateChanged);
            ctx.events.push(CoreEvent::ViewChanged);
        }
        Ok(None) => {
            let msg = if trimmed.is_empty() {
                format!("Cleared label at ${address:04X}")
            } else if trimmed.contains(['+', '-']) {
                format!("Cleared symbolic offset at ${address:04X}")
            } else {
                format!("Applied label '{trimmed}' to ${address:04X}")
            };
            ctx.events.push(CoreEvent::StatusMessage(msg));
            ctx.events.push(CoreEvent::StateChanged);
            ctx.events.push(CoreEvent::ViewChanged);
        }
        Err(err) => {
            ctx.events.push(CoreEvent::StatusMessage(err));
        }
    }
}

/// Applies or clears an enum operand annotation at `location`.
fn handle_apply_enum_usage(
    ctx: &mut ActionContext<'_>,
    location: Location,
    address: Addr,
    enum_name: Option<&str>,
) {
    let old_enum = ctx
        .state
        .annotations
        .get(location)
        .and_then(|e| e.enum_usage.clone());
    let command = Command::SetEnumUsage {
        location,
        new_enum: enum_name.map(String::from),
        old_enum,
    };
    ctx.preserve_cursor(|c| {
        command.apply(c.state);
        c.state.push_command(command);
        c.state.disassemble();
    });
    let msg = match enum_name {
        Some(name) => format!("Applied enum '{name}' at ${address:04X}"),
        None => format!("Cleared enum usage at ${address:04X}"),
    };
    ctx.events.push(CoreEvent::StatusMessage(msg));
    ctx.events.push(CoreEvent::StateChanged);
    ctx.events.push(CoreEvent::ViewChanged);
}

/// Applies a user side comment or line comment at `location`.
fn handle_apply_comment(
    ctx: &mut ActionContext<'_>,
    location: Location,
    address: Addr,
    text: &str,
    kind: CommentKind,
) {
    let command = ctx
        .state
        .create_set_comment_command_at(location, Some(text), kind);
    ctx.preserve_cursor(|c| {
        command.apply(c.state);
        c.state.push_command(command);
        c.state.disassemble();
    });
    ctx.events.push(CoreEvent::StatusMessage(format!(
        "Comment updated at ${address:04X}"
    )));
    ctx.events.push(CoreEvent::StateChanged);
    ctx.events.push(CoreEvent::ViewChanged);
}

/// Opens the label editor dialog for the [`Location`] at `(cursor_index, sub_cursor_index)`.
fn handle_set_label(ctx: &mut ActionContext<'_>) {
    let Some(line) = ctx.state.disassembly.get(ctx.view.cursor_index) else {
        return;
    };
    if let DisassemblyLineKind::RegionStart(rid) | DisassemblyLineKind::PreLabel(rid) = line.kind {
        let Some(region) = ctx.state.address_map.region_by_id(rid) else {
            return;
        };
        let physical_address = ctx.state.address_map.physical_addr(region.file_start);
        let initial_name = region.pre_label.clone().unwrap_or_default();
        ctx.events
            .push(CoreEvent::DialogRequested(DialogType::RegionPreLabel {
                region_id: rid,
                physical_address,
                initial_name,
            }));
        ctx.events.push(CoreEvent::StatusMessage(format!(
            "Set Pre-Label for R{} (storage ${:04X})",
            rid.0, physical_address.0
        )));
        return;
    }
    if matches!(
        line.kind,
        DisassemblyLineKind::RegionEnd(_) | DisassemblyLineKind::HeaderComment
    ) {
        return;
    }
    if ctx.state.is_line_non_addressable(line) {
        ctx.events.push(CoreEvent::StatusMessage(
            "Cannot set label on Non-Addressable bytes".to_string(),
        ));
        return;
    }

    let is_external = line.external_label_address.is_some();
    let target_addr = line.address_at_sub_index(ctx.state, ctx.view.sub_cursor_index);
    let target_loc = ctx
        .state
        .scope_start_header_offset(ctx.view.cursor_index)
        .map(Location::Offset)
        .unwrap_or_else(|| line.location_at_sub_index(ctx.state, ctx.view.sub_cursor_index));
    let user_label = ctx
        .state
        .labels
        .get(&target_loc)
        .and_then(|v| v.iter().find(|l| l.kind == LabelKind::User));

    let active_addr_offset = if user_label.is_none()
        && symbols::has_active_address_offset(
            target_loc,
            &ctx.state.labels,
            &ctx.state.annotations,
            &ctx.state.address_map,
        ) {
        ctx.state
            .annotations
            .get(target_loc)
            .and_then(|e| e.address_offset)
            .filter(|sym| sym.matches_target(target_addr, &ctx.state.address_map))
    } else {
        None
    };

    if is_external {
        let (initial_name, is_local) = if let Some(sym) = active_addr_offset {
            (
                ctx.state.format_symbolic_offset_at(
                    sym,
                    None,
                    OffsetAddressing::for_address(target_addr),
                ),
                false,
            )
        } else {
            let existing =
                user_label.or_else(|| ctx.state.labels.get(&target_loc).and_then(|v| v.first()));
            let local = existing.is_some_and(|l| l.label_type == LabelType::LocalUserDefined);
            (existing.map(|l| l.name.clone()).unwrap_or_default(), local)
        };
        ctx.events
            .push(CoreEvent::DialogRequested(DialogType::Label {
                address: target_addr,
                location: target_loc,
                initial_name,
                is_local,
                is_external: true,
            }));
        ctx.events.push(CoreEvent::StatusMessage(format!(
            "Edit External Label for ${target_addr:04X}"
        )));
    } else {
        let (initial_name, is_local) = if let Some(sym) = active_addr_offset {
            (
                ctx.state.format_symbolic_offset_at(
                    sym,
                    Some(target_loc),
                    OffsetAddressing::for_address(target_addr),
                ),
                false,
            )
        } else {
            let local = user_label.is_some_and(|l| l.label_type == LabelType::LocalUserDefined);
            (
                user_label.map(|l| l.name.clone()).unwrap_or_default(),
                local,
            )
        };
        ctx.events
            .push(CoreEvent::DialogRequested(DialogType::Label {
                address: target_addr,
                location: target_loc,
                initial_name,
                is_local,
                is_external: false,
            }));
        ctx.events.push(CoreEvent::StatusMessage(format!(
            "Set User Label at ${target_addr:04X}"
        )));
    }
}

/// Submission payload checked by [`validate_symbolic_offset_submission`] and applied by
/// [`AppAction::ApplySymbolicOffset`].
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

/// Checked symbolic offset mutation plan ready for execution on [`AppState`](AppState).
enum SymbolicOffsetPlan {
    Operand {
        updates: Vec<SymbolicOffsetUpdate>,
        site_count: usize,
        is_clear: bool,
    },
    Address {
        updates: Vec<SymbolicOffsetUpdate>,
        site_locations: Vec<Location>,
        is_clear: bool,
    },
}

/// Resolves the canonical site [`Location`] for `req` when given explicitly or via `site_address`.
#[must_use]
fn submission_site_location(
    state: &AppState,
    req: &SymbolicOffsetSubmission<'_>,
) -> Option<Location> {
    req.site_location.or_else(|| {
        req.site_address
            .map(|sa| state.addr_to_location_fallback(sa))
    })
}

/// Resolves `target_addr` relative to an optional `site_loc`, distinguishing normal locations,
/// region pre-labels, and unpinned ambiguous overlays.
#[must_use]
fn resolve_site_resolution_target(
    state: &AppState,
    site_loc: Option<Location>,
    target_addr: Addr,
) -> ResolutionTarget {
    if let Some(site) = site_loc {
        if let Location::External {
            space: ExternalSpace::Isolated(rid),
            ..
        } = site
        {
            let loc = state
                .address_map
                .region_by_id(rid)
                .and_then(|r| r.addr_to_offset(target_addr))
                .map_or_else(
                    || Location::external_isolated(target_addr, rid),
                    Location::Offset,
                );
            return ResolutionTarget::Location(loc);
        }
        let target_pin = state.annotations.get(site).and_then(|e| e.target_region);
        return state.address_map.resolve_target(
            site.offset(),
            target_addr,
            target_pin,
            state.raw_data.len(),
        );
    }
    let candidates = state
        .address_map
        .candidates_for_addr(target_addr, state.raw_data.len());
    match candidates.as_slice() {
        [] => ResolutionTarget::Location(Location::external_base(target_addr)),
        &[candidate] => ResolutionTarget::Location(Location::Offset(candidate.offset)),
        _ => ResolutionTarget::Ambiguous(candidates.iter().map(|c| c.space).collect()),
    }
}

/// Resolves `target_addr` from `site_loc` for Tier 2 global address-offset targets, rejecting
/// region pre-labels and unpinned ambiguous overlay targets.
fn resolve_site_target_location(
    state: &AppState,
    site_loc: Location,
    target_addr: Addr,
) -> Result<Location, String> {
    match resolve_site_resolution_target(state, Some(site_loc), target_addr) {
        ResolutionTarget::Location(Location::PreLabel(_)) => Err(
            "Global address offset cannot target a region pre-label; use an operand offset instead"
                .to_string(),
        ),
        ResolutionTarget::Location(loc) => Ok(loc),
        ResolutionTarget::Ambiguous(_) => Err(format!(
            "Target address ${:04X} is ambiguous across multiple regions",
            target_addr.0
        )),
    }
}

/// Resolves the canonical target [`Location`] for `req`.
fn submission_target_location(
    state: &AppState,
    req: &SymbolicOffsetSubmission<'_>,
    site_loc: Option<Location>,
) -> Result<Location, String> {
    if let Some(loc) = req.target_location {
        return Ok(loc);
    }
    if let Some(site) = site_loc {
        return resolve_site_target_location(state, site, req.target_address);
    }
    Ok(state.base_location_for_addr(req.target_address))
}

/// Checks `req` against `state` and produces the exact Tier 1 or Tier 2 update plan.
fn plan_symbolic_offset_submission(
    state: &AppState,
    req: &SymbolicOffsetSubmission<'_>,
) -> Result<SymbolicOffsetPlan, String> {
    let is_clear = AppState::is_symbolic_clear_input(req.input);

    match (req.offset_range, req.address_range) {
        (None, None) => {
            let site_loc = submission_site_location(state, req);
            if !req.is_global {
                let Some(site) = site_loc else {
                    return Err(
                        "Operand-only symbolic offset requires an instruction or table site"
                            .to_string(),
                    );
                };
                let scope = site
                    .offset()
                    .and_then(|off| state.enclosing_scope_for_offset(off));
                let parsed = state.parse_symbolic_offset_input_at(
                    Some(site),
                    req.input,
                    req.target_address,
                    OffsetAddressing::from_zero_page(req.is_zero_page_mode),
                    scope,
                )?;
                let mut updates = Vec::with_capacity(2);
                if let Some(pc) = site.offset()
                    && let Some(pair) = state.split_table_pair_at_offset(pc)
                {
                    let first_loc = Location::Offset(pair.first_off);
                    let second_loc = Location::Offset(pair.second_off);
                    updates.push(SymbolicOffsetUpdate {
                        location: first_loc,
                        offset: parsed,
                    });
                    if second_loc != first_loc
                        && state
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

            let target_loc = submission_target_location(state, req, site_loc)?;
            let scope = site_loc
                .and_then(Location::offset)
                .and_then(|off| state.enclosing_scope_for_offset(off))
                .or_else(|| {
                    target_loc
                        .offset()
                        .and_then(|off| state.enclosing_scope_for_offset(off))
                });
            let parsed = state.parse_symbolic_offset_input_at(
                site_loc.or(Some(target_loc)),
                req.input,
                req.target_address,
                OffsetAddressing::from_zero_page(
                    req.is_zero_page_mode || req.target_address.0 <= 0x00FF,
                ),
                scope,
            )?;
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
            if start_off > end_off || end_off >= state.raw_data.len() {
                return Err(format!(
                    "Invalid symbolic offset byte range +${start_off:04X}..=+${end_off:04X}"
                ));
            }

            let mut base_cache = SymbolicBaseCache::default();
            if !req.is_global {
                let targets = state.effective_targets_with_pair_in_offset_range(start_off, end_off);
                if targets.is_empty() {
                    return Err(format!(
                        "No instruction operands or address table entries found in +${start_off:04X}..=+${end_off:04X}"
                    ));
                }
                return plan_operand_target_updates(
                    state,
                    &targets,
                    req.input,
                    is_clear,
                    &mut base_cache,
                );
            }

            if req.site_location.is_some() || req.site_address.is_some() {
                let targets = state.effective_targets_with_pair_in_offset_range(start_off, end_off);
                if !targets.is_empty() {
                    return plan_global_target_updates(
                        state,
                        &targets,
                        req.input,
                        is_clear,
                        &mut base_cache,
                    );
                }
            }

            let is_multi_range = start_off < end_off;
            let mut updates = Vec::with_capacity(end_off - start_off + 1);
            for off in start_off..=end_off {
                let Some(addr) = state.address_map.offset_to_addr(off) else {
                    continue;
                };
                let loc = Location::Offset(off);
                let scope = state.enclosing_scope_for_offset(off);
                let parsed = state.parse_symbolic_offset_input_at_cached(
                    Some(loc),
                    req.input,
                    addr,
                    OffsetAddressing::for_address(addr),
                    scope,
                    &mut base_cache,
                )?;
                if is_multi_range && !is_clear && parsed.is_none() {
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
                is_clear,
            })
        }
        (None, Some((start_addr, end_addr))) => {
            if start_addr > end_addr {
                return Err(format!(
                    "Invalid symbolic offset range ${start_addr:04X}..=${end_addr:04X}"
                ));
            }

            let mut base_cache = SymbolicBaseCache::default();
            if !req.is_global {
                if state.is_external(start_addr) || state.is_external(end_addr) {
                    return Err(format!(
                        "Operand scope requires addresses inside loaded binary range, got ${start_addr:04X}..=${end_addr:04X}"
                    ));
                }
                let targets = state.effective_targets_with_pair_in_range(start_addr, end_addr);
                if targets.is_empty() {
                    return Err(format!(
                        "No instruction operands or address table entries found in ${start_addr:04X}..=${end_addr:04X}"
                    ));
                }
                return plan_operand_target_updates(
                    state,
                    &targets,
                    req.input,
                    is_clear,
                    &mut base_cache,
                );
            }

            if req.site_address.is_some()
                && !state.is_external(start_addr)
                && !state.is_external(end_addr)
            {
                let targets = state.effective_targets_with_pair_in_range(start_addr, end_addr);
                if !targets.is_empty() {
                    return plan_global_target_updates(
                        state,
                        &targets,
                        req.input,
                        is_clear,
                        &mut base_cache,
                    );
                }
            }

            let isolated_rid = match req.target_location {
                Some(Location::External {
                    space: ExternalSpace::Isolated(rid),
                    ..
                }) => Some(rid),
                _ => None,
            };
            let is_multi_range = start_addr < end_addr;
            let mut updates = Vec::with_capacity(usize::from(end_addr.0 - start_addr.0) + 1);
            for addr_u16 in start_addr.0..=end_addr.0 {
                let addr = Addr(addr_u16);
                let loc = if let Some(rid) = isolated_rid {
                    state
                        .address_map
                        .region_by_id(rid)
                        .and_then(|r| r.addr_to_offset(addr))
                        .map_or_else(|| Location::external_isolated(addr, rid), Location::Offset)
                } else {
                    state.addr_to_location_fallback(addr)
                };
                let scope = loc
                    .offset()
                    .and_then(|off| state.enclosing_scope_for_offset(off));
                let parsed = state.parse_symbolic_offset_input_at_cached(
                    Some(loc),
                    req.input,
                    addr,
                    OffsetAddressing::for_address(addr),
                    scope,
                    &mut base_cache,
                )?;
                if is_multi_range && !is_clear && parsed.is_none() {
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
                is_clear,
            })
        }
    }
}

/// Plans Tier 1 `operand_offset` updates across a list of `OperandTargetSite`s.
fn plan_operand_target_updates(
    state: &AppState,
    targets: &[OperandTargetSite],
    input: &str,
    is_clear: bool,
    base_cache: &mut SymbolicBaseCache,
) -> Result<SymbolicOffsetPlan, String> {
    let mut updates = Vec::with_capacity(targets.len() * 2);
    for t in targets {
        let scope = t
            .site_location
            .offset()
            .and_then(|off| state.enclosing_scope_for_offset(off));
        let parsed = state.parse_symbolic_offset_input_at_cached(
            Some(t.site_location),
            input,
            t.raw_target,
            OffsetAddressing::from_zero_page(t.is_zero_page_mode),
            scope,
            base_cache,
        )?;
        updates.push(SymbolicOffsetUpdate {
            location: t.site_location,
            offset: parsed,
        });
        if let Some(second_loc) = t.second_pair_location
            && second_loc != t.site_location
            && state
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
    Ok(SymbolicOffsetPlan::Operand {
        updates,
        site_count: targets.len(),
        is_clear,
    })
}

/// Plans deduplicated Tier 2 `address_offset` updates across a list of `OperandTargetSite`s.
fn plan_global_target_updates(
    state: &AppState,
    targets: &[OperandTargetSite],
    input: &str,
    is_clear: bool,
    base_cache: &mut SymbolicBaseCache,
) -> Result<SymbolicOffsetPlan, String> {
    struct GlobalTargetRequest {
        raw_target: Addr,
        site_loc: Location,
        is_zero_page: bool,
    }

    let mut target_reqs: BTreeMap<Location, GlobalTargetRequest> = BTreeMap::new();
    let mut site_locations = Vec::with_capacity(targets.len() * 2);
    for t in targets {
        let target_loc = resolve_site_target_location(state, t.site_location, t.raw_target)?;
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
            .and_then(|off| state.enclosing_scope_for_offset(off))
            .or_else(|| {
                target_loc
                    .offset()
                    .and_then(|off| state.enclosing_scope_for_offset(off))
            });
        let parsed = state.parse_symbolic_offset_input_at_cached(
            Some(target_req.site_loc),
            input,
            target_req.raw_target,
            OffsetAddressing::from_zero_page(target_req.is_zero_page),
            scope,
            base_cache,
        )?;
        if is_multi_targets && !is_clear && parsed.is_none() {
            continue;
        }
        updates.push(SymbolicOffsetUpdate {
            location: target_loc,
            offset: parsed,
        });
    }
    Ok(SymbolicOffsetPlan::Address {
        updates,
        site_locations,
        is_clear,
    })
}

/// Checks a symbolic offset dialog submission without mutating [`AppState`].
///
/// Frontends call this before emitting [`AppAction::ApplySymbolicOffset`]. Invalid expressions
/// show an inline error and keep the dialog open with user text intact.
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
    plan_symbolic_offset_submission(state, req).map(|_| ())
}

/// Suggests an initial expression for a multi-target operand range (such as an `RTS` dispatch table).
#[must_use]
fn suggest_multi_operand_expression(state: &AppState, targets: &[OperandTargetSite]) -> String {
    let Some(&first) = targets.first() else {
        return String::new();
    };

    let resolve_tier1 = |t: OperandTargetSite| -> Option<SymbolicOffset> {
        state
            .annotations
            .get(t.site_location)
            .and_then(|e| e.operand_offset)
            .or_else(|| {
                t.second_pair_location
                    .and_then(|s| state.annotations.get(s))
                    .and_then(|e| e.operand_offset)
            })
            .filter(|sym| sym.matches_target(t.raw_target, &state.address_map))
    };

    if let Some(first_sym) = resolve_tier1(first) {
        let same_base = targets
            .iter()
            .all(|&t| resolve_tier1(t).is_some_and(|s| s.base == first_sym.base));
        if same_base {
            let full = state.format_symbolic_offset_at(
                first_sym,
                Some(first.site_location),
                OffsetAddressing::from_zero_page(first.is_zero_page_mode),
            );
            if let Some(op_idx) = full.find(['+', '-']) {
                return full[..op_idx].trim().to_string();
            }
        }
        let same_offset = targets
            .iter()
            .all(|&t| resolve_tier1(t).is_some_and(|s| s.offset == first_sym.offset));
        if same_offset {
            let sign = if first_sym.offset >= 0 { '+' } else { '-' };
            let mag = first_sym.offset.unsigned_abs();
            return match first_sym.radix {
                OffsetRadix::Decimal => format!("{sign}{mag}"),
                OffsetRadix::Hex => format!("{sign}${mag:x}"),
            };
        }
    }

    // Check RTS dispatch and 1-based tables: suggest "-1" when every `target + 1` has a label.
    let all_plus1_labelled = targets.iter().all(|t| {
        t.raw_target.0 < 0xFFFF && {
            let cand = Addr(t.raw_target.0 + 1);
            let cand_loc = state
                .resolve_location_from_site(Some(t.site_location), cand)
                .unwrap_or_else(|| state.addr_to_location_fallback(cand));
            (!t.is_zero_page_mode || cand.0 <= 0x00FF)
                && (!state.labels.get(&cand_loc).is_none_or(Vec::is_empty)
                    || (cand_loc
                        .offset()
                        .is_none_or(|off| state.address_map.region_at_offset(off).is_none())
                        && !state.effective_labels_at(cand).is_empty()))
                && !symbols::has_active_address_offset(
                    cand_loc,
                    &state.labels,
                    &state.annotations,
                    &state.address_map,
                )
        }
    });
    if all_plus1_labelled {
        return "-1".to_string();
    }

    String::new()
}

/// Extracts the bare base token before any `+` or `-` operator in `expr`.
#[must_use]
fn extract_base_token(expr: &str) -> String {
    if let Some(op_idx) = expr.find(['+', '-']) {
        expr[..op_idx].trim().to_string()
    } else {
        expr.trim().to_string()
    }
}

/// Suggests a bare struct base symbol name at `(start_loc, start_addr)` spanning up to
/// `next_loc_opt`.
#[must_use]
fn suggest_struct_range_base(
    state: &AppState,
    start_loc: Location,
    start_addr: Addr,
    next_loc_opt: Option<(Location, Addr)>,
) -> String {
    let start_suppressed = symbols::has_active_address_offset(
        start_loc,
        &state.labels,
        &state.annotations,
        &state.address_map,
    );
    if !start_suppressed {
        if let Some(label) = state
            .labels
            .get(&start_loc)
            .filter(|v| {
                v.iter()
                    .any(|l| matches!(l.kind, LabelKind::User | LabelKind::System))
            })
            .and_then(|v| resolve_label(v, start_addr.0, &state.settings))
        {
            return label.name.clone();
        }
        let is_base_space = match start_loc {
            Location::Offset(off) => state.address_map.region_at_offset(off).is_none(),
            Location::External { space, .. } => space == ExternalSpace::Base,
            Location::PreLabel(_) => false,
        };
        if is_base_space
            && !state.excluded_addresses.contains(&start_addr)
            && let Some(sys_label) = state
                .system_labels
                .get(&start_addr)
                .and_then(|v| resolve_label(v, start_addr.0, &state.settings))
        {
            return sys_label.name.clone();
        }
    } else if let Some(sym) = state
        .annotations
        .get(start_loc)
        .and_then(|e| e.address_offset)
        .filter(|sym| sym.matches_target(start_addr, &state.address_map))
    {
        return extract_base_token(&state.format_symbolic_offset_at(
            sym,
            None,
            OffsetAddressing::for_address(start_addr),
        ));
    }

    if let Some((next_loc, next_addr)) = next_loc_opt
        && symbols::has_active_address_offset(
            next_loc,
            &state.labels,
            &state.annotations,
            &state.address_map,
        )
        && let Some(sym) = state
            .annotations
            .get(next_loc)
            .and_then(|e| e.address_offset)
            .filter(|sym| sym.matches_target(next_addr, &state.address_map))
    {
        return extract_base_token(&state.format_symbolic_offset_at(
            sym,
            None,
            OffsetAddressing::for_address(next_addr),
        ));
    }

    if !start_suppressed
        && let Some(auto_label) = state
            .labels
            .get(&start_loc)
            .and_then(|v| resolve_label(v, start_addr.0, &state.settings))
    {
        return auto_label.name.clone();
    }

    let suggestion = state.suggest_symbolic_offset_at(
        None,
        start_addr,
        OffsetAddressing::for_address(start_addr),
    );
    extract_base_token(&suggestion.expression)
}

/// Opens a single-address global Tier 2 `DialogType::SymbolicOffset` for `(loc, addr)`.
fn open_single_global_symbolic_offset_dialog(
    ctx: &mut ActionContext<'_>,
    loc: Location,
    addr: Addr,
) {
    let is_zp = addr.0 <= 0x00FF;
    let suggestion = ctx.state.suggest_symbolic_offset_at(
        Some(loc),
        addr,
        OffsetAddressing::from_zero_page(is_zp),
    );
    ctx.events
        .push(CoreEvent::DialogRequested(DialogType::SymbolicOffset {
            site_address: None,
            site_location: None,
            target_address: addr,
            target_location: Some(loc),
            address_range: None,
            offset_range: None,
            initial_input: suggestion.expression,
            is_global: true,
            lock_global: true,
            is_zero_page_mode: is_zp,
        }));
    ctx.events.push(CoreEvent::StatusMessage(format!(
        "Set Symbolic Offset for ${addr:04X}"
    )));
}

/// Dispatches `DialogType::SymbolicOffset` across an in-binary byte offset range `byte_range`.
fn open_symbolic_offset_dialog_for_byte_range(
    ctx: &mut ActionContext<'_>,
    byte_range: Range<usize>,
    has_selection: bool,
) {
    let start_off = byte_range.start;
    let end_off = byte_range.end.saturating_sub(1);
    let Some(start_addr) = ctx.state.address_map.offset_to_addr(start_off) else {
        ctx.events.push(CoreEvent::StatusMessage(
            "Symbolic offset is unavailable for Non-Addressable bytes".to_string(),
        ));
        return;
    };
    let end_addr = ctx
        .state
        .address_map
        .offset_to_addr(end_off)
        .unwrap_or_else(|| ctx.state.address_map.physical_addr(end_off));
    let targets = ctx
        .state
        .effective_targets_with_pair_in_offset_range(start_off, end_off);

    if targets.len() == 1 {
        let t = targets[0];
        let target_loc = ctx
            .state
            .resolve_location_from_site(Some(t.site_location), t.raw_target);
        let suggestion = ctx.state.suggest_symbolic_offset_at(
            Some(t.site_location),
            t.raw_target,
            OffsetAddressing::from_zero_page(t.is_zero_page_mode),
        );
        ctx.events
            .push(CoreEvent::DialogRequested(DialogType::SymbolicOffset {
                site_address: Some(t.site_addr),
                site_location: Some(t.site_location),
                target_address: t.raw_target,
                target_location: target_loc,
                address_range: None,
                offset_range: None,
                initial_input: suggestion.expression,
                is_global: suggestion.default_is_global,
                lock_global: false,
                is_zero_page_mode: t.is_zero_page_mode,
            }));
        ctx.events.push(CoreEvent::StatusMessage(format!(
            "Set Symbolic Offset for ${:04X}",
            t.raw_target.0
        )));
        return;
    }

    if targets.len() > 1 {
        let first = targets[0];
        let first_target_loc = ctx
            .state
            .resolve_location_from_site(Some(first.site_location), first.raw_target);
        let initial_input = suggest_multi_operand_expression(ctx.state, &targets);
        ctx.events
            .push(CoreEvent::DialogRequested(DialogType::SymbolicOffset {
                site_address: Some(first.site_addr),
                site_location: Some(first.site_location),
                target_address: first.raw_target,
                target_location: first_target_loc,
                address_range: Some((start_addr, end_addr)),
                offset_range: Some(OffsetSpan {
                    start: start_off,
                    end: end_off,
                }),
                initial_input,
                is_global: false,
                lock_global: false,
                is_zero_page_mode: first.is_zero_page_mode,
            }));
        ctx.events.push(CoreEvent::StatusMessage(format!(
            "Set Symbolic Offset for {} entries (${start_addr:04X}..=${end_addr:04X})",
            targets.len()
        )));
        return;
    }

    let has_non_code = (byte_range.start..byte_range.end)
        .any(|pc| ctx.state.block_types.get(pc) != Some(&BlockType::Code));
    let has_existing_offset = (byte_range.start..byte_range.end).any(|pc| {
        ctx.state
            .annotations
            .get(Location::Offset(pc))
            .and_then(|e| e.address_offset)
            .is_some()
    });

    if !has_non_code && !has_existing_offset {
        let msg = if has_selection {
            "Selected instructions have no address operands for symbolic offset"
        } else {
            "Current instruction has no address operand for symbolic offset"
        };
        ctx.events.push(CoreEvent::StatusMessage(msg.to_string()));
        return;
    }

    if start_off < end_off && (has_non_code || has_selection) {
        let next_loc_opt = ctx
            .state
            .address_map
            .offset_to_addr(start_off + 1)
            .map(|next_addr| (Location::Offset(start_off + 1), next_addr));
        let initial_input = suggest_struct_range_base(
            ctx.state,
            Location::Offset(start_off),
            start_addr,
            next_loc_opt,
        );
        ctx.events
            .push(CoreEvent::DialogRequested(DialogType::SymbolicOffset {
                site_address: None,
                site_location: None,
                target_address: start_addr,
                target_location: Some(Location::Offset(start_off)),
                address_range: Some((start_addr, end_addr)),
                offset_range: Some(OffsetSpan {
                    start: start_off,
                    end: end_off,
                }),
                initial_input,
                is_global: true,
                lock_global: true,
                is_zero_page_mode: start_addr.0 <= 0x00FF,
            }));
        ctx.events.push(CoreEvent::StatusMessage(format!(
            "Set Symbolic Offset for ${start_addr:04X}..=${end_addr:04X}"
        )));
    } else {
        open_single_global_symbolic_offset_dialog(ctx, Location::Offset(start_off), start_addr);
    }
}

/// Opens [`DialogType::SymbolicOffset`](DialogType::SymbolicOffset) prefilled for the
/// current operand, pointer table, external equate, or data/struct selection.
fn handle_symbolic_offset_dialog(ctx: &mut ActionContext<'_>) {
    let has_selection = ctx.view.is_visual_mode || ctx.view.selection_start.is_some();

    if has_selection {
        let start_idx = ctx.view.selection_start.unwrap_or(ctx.view.cursor_index);
        let end_idx = ctx.view.cursor_index;
        let (min_idx, max_idx) = (start_idx.min(end_idx), start_idx.max(end_idx));
        let Some(slice) = ctx.state.disassembly.get(min_idx..=max_idx) else {
            ctx.events.push(CoreEvent::StatusMessage(
                "Invalid selection for symbolic offset".to_string(),
            ));
            return;
        };

        if let Some(byte_range) = slice_byte_offset_range(ctx.state, slice) {
            open_symbolic_offset_dialog_for_byte_range(ctx, byte_range, true);
            return;
        }

        let ext_entries: Vec<(Location, Addr)> = slice
            .iter()
            .filter_map(|l| {
                l.external_label_address
                    .map(|a| (ctx.state.line_location(l), a))
            })
            .collect();
        if let (Some(&(first_loc, first_ext)), Some(&(_, last_ext))) =
            (ext_entries.first(), ext_entries.last())
        {
            let (min_ext, max_ext) = (first_ext.min(last_ext), first_ext.max(last_ext));
            if min_ext == max_ext {
                open_single_global_symbolic_offset_dialog(ctx, first_loc, min_ext);
            } else {
                let min_loc = ext_entries
                    .iter()
                    .find(|&&(_, a)| a == min_ext)
                    .map_or(first_loc, |&(l, _)| l);
                let next_opt = (min_ext.0 < 0xFFFF).then(|| {
                    let next_addr = Addr(min_ext.0 + 1);
                    let next_loc = match min_loc {
                        Location::External { space, .. } => Location::External {
                            addr: next_addr,
                            space,
                        },
                        Location::Offset(_) | Location::PreLabel(_) => {
                            ctx.state.addr_to_location_fallback(next_addr)
                        }
                    };
                    (next_loc, next_addr)
                });
                let initial_input =
                    suggest_struct_range_base(ctx.state, min_loc, min_ext, next_opt);
                ctx.events
                    .push(CoreEvent::DialogRequested(DialogType::SymbolicOffset {
                        site_address: None,
                        site_location: None,
                        target_address: min_ext,
                        target_location: Some(min_loc),
                        address_range: Some((min_ext, max_ext)),
                        offset_range: None,
                        initial_input,
                        is_global: true,
                        lock_global: true,
                        is_zero_page_mode: min_ext.0 <= 0x00FF,
                    }));
                ctx.events.push(CoreEvent::StatusMessage(format!(
                    "Set Symbolic Offset for ${min_ext:04X}..=${max_ext:04X}"
                )));
            }
            return;
        }

        ctx.events.push(CoreEvent::StatusMessage(
            "Symbolic offset requires an instruction operand, pointer table, or data field"
                .to_string(),
        ));
        return;
    }

    // Single-line invocation (no active visual selection).
    let Some(line) = ctx.state.disassembly.get(ctx.view.cursor_index) else {
        ctx.events.push(CoreEvent::StatusMessage(
            "Invalid cursor position".to_string(),
        ));
        return;
    };

    if let Some(ext_addr) = line.external_label_address {
        let ext_loc = ctx.state.line_location(line);
        open_single_global_symbolic_offset_dialog(ctx, ext_loc, ext_addr);
        return;
    }

    // Mid-instruction label sub-cursor edits that intermediate byte's Tier 2 address offset.
    let sub_addr = line.address_at_sub_index(ctx.state, ctx.view.sub_cursor_index);
    let sub_loc = line.location_at_sub_index(ctx.state, ctx.view.sub_cursor_index);
    if sub_loc != ctx.state.line_location(line) {
        open_single_global_symbolic_offset_dialog(ctx, sub_loc, sub_addr);
        return;
    }

    let Some(byte_range) = line_byte_offset_range(ctx.state, line) else {
        ctx.events.push(CoreEvent::StatusMessage(
            "Symbolic offset requires an instruction operand, pointer table, or data field"
                .to_string(),
        ));
        return;
    };

    open_symbolic_offset_dialog_for_byte_range(ctx, byte_range, false);
}

/// Applies or clears Tier 1 (`operand_offset`) or Tier 2 (`address_offset`) symbolic offsets
/// from [`AppAction::ApplySymbolicOffset`].
fn handle_apply_symbolic_offset(ctx: &mut ActionContext<'_>, req: &SymbolicOffsetSubmission<'_>) {
    let plan = match plan_symbolic_offset_submission(ctx.state, req) {
        Ok(plan) => plan,
        Err(err) => {
            ctx.events.push(CoreEvent::StatusMessage(err));
            return;
        }
    };

    let site_loc_hint = submission_site_location(ctx.state, req);
    let status_msg = match plan {
        SymbolicOffsetPlan::Operand {
            updates,
            site_count,
            is_clear,
        } => {
            let single_formatted = (site_count == 1)
                .then(|| updates.first().and_then(|u| u.offset))
                .flatten();
            ctx.preserve_cursor(|c| {
                c.state.apply_operand_offsets_at(&updates);
                c.view.clear_all_selections();
            });
            if is_clear {
                if site_count == 1 {
                    format!(
                        "Cleared operand symbolic offset for ${:04X}",
                        req.target_address.0
                    )
                } else {
                    format!("Cleared operand symbolic offset on {site_count} entries")
                }
            } else if let Some(sym) = single_formatted {
                let expr = ctx.state.format_symbolic_offset_at(
                    sym,
                    site_loc_hint,
                    OffsetAddressing::from_zero_page(req.is_zero_page_mode),
                );
                format!("Set operand symbolic offset to '{expr}'")
            } else {
                format!("Applied operand symbolic offset to {site_count} entries")
            }
        }
        SymbolicOffsetPlan::Address {
            updates,
            site_locations,
            is_clear,
        } => {
            let count = updates.len();
            let first_site = site_locations.first().copied();
            let single_formatted = (count == 1)
                .then(|| {
                    updates.first().and_then(|u| {
                        u.offset.map(|s| {
                            (
                                ctx.state
                                    .location_to_addr(u.location)
                                    .unwrap_or(req.target_address),
                                s,
                            )
                        })
                    })
                })
                .flatten();
            ctx.preserve_cursor(|c| {
                c.state
                    .apply_address_offsets_for_sites_at(&updates, &site_locations);
                c.view.clear_all_selections();
            });
            if is_clear {
                if count == 1 {
                    format!("Cleared symbolic offset at ${:04X}", req.target_address.0)
                } else {
                    format!("Cleared symbolic offset on {count} addresses")
                }
            } else if let Some((addr, sym)) = single_formatted {
                let expr = ctx.state.format_symbolic_offset_at(
                    sym,
                    first_site,
                    OffsetAddressing::for_address(addr),
                );
                format!("Applied symbolic offset '{expr}' globally to ${addr:04X}")
            } else {
                format!("Applied global symbolic offset to {count} addresses")
            }
        }
    };

    ctx.events.push(CoreEvent::StatusMessage(status_msg));
    ctx.events.push(CoreEvent::StateChanged);
    ctx.events.push(CoreEvent::ViewChanged);
}

/// Computes the nudged [`SymbolicOffset`](SymbolicOffset) (`new_offset = current_offset + delta`,
/// `new_base = effective_target - new_offset`), returning `Ok(None)` when `new_offset == 0`.
fn compute_nudged_symbolic_offset(
    state: &AppState,
    site_loc: Option<Location>,
    effective_target: Addr,
    current: Option<SymbolicOffset>,
    delta: i16,
    is_zero_page_mode: bool,
) -> Result<Option<SymbolicOffset>, String> {
    let valid_current =
        current.filter(|sym| sym.matches_target(effective_target, &state.address_map));
    let current_offset = valid_current.map_or(0i16, |sym| sym.offset);
    let radix = valid_current.map_or(OffsetRadix::Decimal, |sym| sym.radix);

    let new_offset_i32 = i32::from(current_offset) + i32::from(delta);
    let new_offset = i16::try_from(new_offset_i32).map_err(|_| {
        format!(
            "Symbolic offset {new_offset_i32} overflows signed 16-bit displacement range (-32768..=32767)"
        )
    })?;
    if new_offset == 0 {
        return Ok(None);
    }

    let new_base_i32 = i32::from(effective_target.0) - i32::from(new_offset);
    if !(0..=0xFFFF).contains(&new_base_i32) {
        return Err(format!(
            "Cannot nudge symbolic offset for ${effective_target:04X} by {delta:+}: base address falls outside $0000..=$FFFF"
        ));
    }

    let base_addr = Addr(new_base_i32 as u16);
    if is_zero_page_mode && base_addr.0 > 0x00FF {
        return Err(format!(
            "2-byte zero-page instruction targeting ${:02X} requires a zero-page base address (<= $00FF), got ${base_addr:04X}",
            effective_target.0
        ));
    }

    let base = match resolve_site_resolution_target(state, site_loc, base_addr) {
        ResolutionTarget::Location(loc) => SymbolicOffsetBase::from_location(loc),
        ResolutionTarget::Ambiguous(_) => {
            return Err(format!(
                "Base address ${base_addr:04X} is ambiguous across multiple regions"
            ));
        }
    };
    Ok(Some(SymbolicOffset {
        base,
        offset: new_offset,
        radix,
    }))
}

/// Resolves either Tier 1 operand sites or active Tier 2 `(Location, Addr)` entries inside `byte_range`.
fn resolve_nudge_targets_in_byte_range(
    state: &AppState,
    byte_range: Range<usize>,
) -> (Vec<OperandTargetSite>, Vec<(Location, Addr)>) {
    let Some(end_off) = byte_range.end.checked_sub(1) else {
        return (Vec::new(), Vec::new());
    };
    let targets = state.effective_targets_with_pair_in_offset_range(byte_range.start, end_off);
    if !targets.is_empty() {
        return (targets, Vec::new());
    }
    let tier2 = (byte_range.start..=end_off)
        .filter_map(|off| {
            let addr = state.address_map.offset_to_addr(off)?;
            let loc = Location::Offset(off);
            symbols::has_active_address_offset(
                loc,
                &state.labels,
                &state.annotations,
                &state.address_map,
            )
            .then_some((loc, addr))
        })
        .collect();
    (Vec::new(), tier2)
}

/// Nudges (`+1` or `-1`) symbolic offsets across the current operand, visual selection, or external equate.
fn handle_nudge_symbolic_offset(ctx: &mut ActionContext<'_>, delta: i16) {
    if delta == 0 {
        return;
    }

    let has_selection = ctx.view.is_visual_mode || ctx.view.selection_start.is_some();

    let (tier1_targets, tier2_locs) = if has_selection {
        let start_idx = ctx.view.selection_start.unwrap_or(ctx.view.cursor_index);
        let end_idx = ctx.view.cursor_index;
        let (min_idx, max_idx) = (start_idx.min(end_idx), start_idx.max(end_idx));
        let Some(slice) = ctx.state.disassembly.get(min_idx..=max_idx) else {
            return;
        };

        if let Some(byte_range) = slice_byte_offset_range(ctx.state, slice) {
            resolve_nudge_targets_in_byte_range(ctx.state, byte_range)
        } else {
            let ext_set: BTreeMap<Location, Addr> = slice
                .iter()
                .filter_map(|l| {
                    l.external_label_address
                        .map(|a| (ctx.state.line_location(l), a))
                })
                .collect();
            (Vec::new(), ext_set.into_iter().collect())
        }
    } else {
        let Some(line) = ctx.state.disassembly.get(ctx.view.cursor_index) else {
            return;
        };
        let sub_addr = line.address_at_sub_index(ctx.state, ctx.view.sub_cursor_index);
        let sub_loc = line.location_at_sub_index(ctx.state, ctx.view.sub_cursor_index);
        if let Some(ext_addr) = line.external_label_address {
            (Vec::new(), vec![(ctx.state.line_location(line), ext_addr)])
        } else if sub_loc != ctx.state.line_location(line) {
            (Vec::new(), vec![(sub_loc, sub_addr)])
        } else if let Some(byte_range) = line_byte_offset_range(ctx.state, line) {
            resolve_nudge_targets_in_byte_range(ctx.state, byte_range)
        } else {
            (Vec::new(), Vec::new())
        }
    };

    if !tier1_targets.is_empty() {
        struct Tier2NudgeRequest {
            raw_target: Addr,
            site_loc: Location,
            is_zero_page: bool,
        }

        let mut tier1_updates = Vec::with_capacity(tier1_targets.len() * 2);
        let mut tier1_sites = Vec::with_capacity(tier1_targets.len());
        let mut tier2_reqs: BTreeMap<Location, Tier2NudgeRequest> = BTreeMap::new();

        for t in &tier1_targets {
            let current_tier1 = ctx
                .state
                .annotations
                .get(t.site_location)
                .and_then(|e| e.operand_offset)
                .or_else(|| {
                    t.second_pair_location
                        .and_then(|second_loc| ctx.state.annotations.get(second_loc))
                        .and_then(|e| e.operand_offset)
                })
                .filter(|sym| {
                    sym.matches_target(t.raw_target, &ctx.state.address_map)
                        && (!t.is_zero_page_mode
                            || sym
                                .base_addr(&ctx.state.address_map)
                                .is_some_and(|b| b.0 <= 0x00FF))
                });

            if current_tier1.is_none()
                && let Some(target_loc) = ctx
                    .state
                    .resolve_location_from_site(Some(t.site_location), t.raw_target)
                && symbols::has_active_address_offset(
                    target_loc,
                    &ctx.state.labels,
                    &ctx.state.annotations,
                    &ctx.state.address_map,
                )
            {
                let is_zero_page = t.is_zero_page_mode || t.raw_target.0 <= 0x00FF;
                tier2_reqs
                    .entry(target_loc)
                    .and_modify(|existing| existing.is_zero_page |= is_zero_page)
                    .or_insert(Tier2NudgeRequest {
                        raw_target: t.raw_target,
                        site_loc: t.site_location,
                        is_zero_page,
                    });
                continue;
            }

            let nudged = match compute_nudged_symbolic_offset(
                ctx.state,
                Some(t.site_location),
                t.raw_target,
                current_tier1,
                delta,
                t.is_zero_page_mode,
            ) {
                Ok(nudged) => nudged,
                Err(err) => {
                    ctx.events.push(CoreEvent::StatusMessage(err));
                    return;
                }
            };

            tier1_updates.push(SymbolicOffsetUpdate {
                location: t.site_location,
                offset: nudged,
            });
            tier1_sites.push((t.site_location, t.raw_target, t.is_zero_page_mode, nudged));
            if let Some(second_loc) = t.second_pair_location
                && second_loc != t.site_location
                && ctx
                    .state
                    .annotations
                    .get(second_loc)
                    .and_then(|e| e.operand_offset)
                    .is_some()
            {
                tier1_updates.push(SymbolicOffsetUpdate {
                    location: second_loc,
                    offset: None,
                });
            }
        }

        let mut tier2_updates = Vec::with_capacity(tier2_reqs.len());
        let mut tier2_addrs_for_summary = Vec::with_capacity(tier2_reqs.len());
        let mut first_tier2_site = None;
        for (target_loc, tier2_req) in tier2_reqs {
            if first_tier2_site.is_none() {
                first_tier2_site = Some(tier2_req.site_loc);
            }
            let current_tier2 = ctx
                .state
                .annotations
                .get(target_loc)
                .and_then(|e| e.address_offset);
            let nudged = match compute_nudged_symbolic_offset(
                ctx.state,
                Some(tier2_req.site_loc),
                tier2_req.raw_target,
                current_tier2,
                delta,
                tier2_req.is_zero_page,
            ) {
                Ok(nudged) => nudged,
                Err(err) => {
                    ctx.events.push(CoreEvent::StatusMessage(err));
                    return;
                }
            };
            tier2_updates.push(SymbolicOffsetUpdate {
                location: target_loc,
                offset: nudged,
            });
            tier2_addrs_for_summary.push(tier2_req.raw_target);
        }

        let total_count = tier1_sites.len() + tier2_updates.len();
        let single_tier1 =
            (tier1_sites.len() == 1 && tier2_updates.is_empty()).then(|| tier1_sites[0]);
        let single_tier2 = (tier1_sites.is_empty() && tier2_updates.len() == 1).then(|| {
            (
                tier2_addrs_for_summary[0],
                tier2_updates[0].offset,
                first_tier2_site,
            )
        });

        ctx.preserve_cursor(|c| {
            c.state
                .apply_combined_symbolic_offsets_at(&tier1_updates, &tier2_updates, &[]);
        });

        let msg = if let Some((site_loc, raw_target, is_zp_mode, maybe_sym)) = single_tier1 {
            if let Some(sym) = maybe_sym {
                let expr = ctx.state.format_symbolic_offset_at(
                    sym,
                    Some(site_loc),
                    OffsetAddressing::from_zero_page(is_zp_mode),
                );
                format!("Symbolic offset: {expr}")
            } else {
                format!("Cleared symbolic offset for ${raw_target:04X}")
            }
        } else if let Some((target_addr, maybe_sym, site_opt)) = single_tier2 {
            if let Some(sym) = maybe_sym {
                let expr = ctx.state.format_symbolic_offset_at(
                    sym,
                    site_opt,
                    OffsetAddressing::for_address(target_addr),
                );
                format!("Global symbolic offset for ${target_addr:04X}: {expr}")
            } else {
                format!("Cleared symbolic offset at ${target_addr:04X}")
            }
        } else {
            format!("Nudged symbolic offset ({delta:+}) on {total_count} entries")
        };

        ctx.events.push(CoreEvent::StatusMessage(msg));
        ctx.events.push(CoreEvent::StateChanged);
        ctx.events.push(CoreEvent::ViewChanged);
        return;
    }

    if !tier2_locs.is_empty() {
        let mut updates = Vec::with_capacity(tier2_locs.len());
        let mut update_addrs = Vec::with_capacity(tier2_locs.len());
        for &(target_loc, target_addr) in &tier2_locs {
            let current = ctx
                .state
                .annotations
                .get(target_loc)
                .and_then(|e| e.address_offset);
            let nudged = match compute_nudged_symbolic_offset(
                ctx.state,
                Some(target_loc),
                target_addr,
                current,
                delta,
                target_addr.0 <= 0x00FF,
            ) {
                Ok(nudged) => nudged,
                Err(err) => {
                    ctx.events.push(CoreEvent::StatusMessage(err));
                    return;
                }
            };
            updates.push(SymbolicOffsetUpdate {
                location: target_loc,
                offset: nudged,
            });
            update_addrs.push(target_addr);
        }

        let count = updates.len();
        let first_summary = (count == 1).then(|| (update_addrs[0], updates[0].offset));

        ctx.preserve_cursor(|c| {
            c.state.apply_address_offsets_for_sites_at(&updates, &[]);
        });

        let msg = if let Some((target_addr, maybe_sym)) = first_summary {
            if let Some(sym) = maybe_sym {
                let expr = ctx.state.format_symbolic_offset_at(
                    sym,
                    None,
                    OffsetAddressing::for_address(target_addr),
                );
                format!("Global symbolic offset for ${target_addr:04X}: {expr}")
            } else {
                format!("Cleared symbolic offset at ${target_addr:04X}")
            }
        } else {
            format!("Nudged global symbolic offset ({delta:+}) on {count} addresses")
        };

        ctx.events.push(CoreEvent::StatusMessage(msg));
        ctx.events.push(CoreEvent::StateChanged);
        ctx.events.push(CoreEvent::ViewChanged);
        return;
    }

    ctx.events.push(CoreEvent::StatusMessage(
        "No symbolic offset target at cursor".to_string(),
    ));
}

/// Returns the immediate operand byte if `line` is an immediate `LDA`, `LDX`, or `LDY` instruction.
fn extract_immediate_load_byte(line: &DisassemblyLine) -> Option<u8> {
    if let Some(op) = &line.opcode
        && op.mode == AddressingMode::Immediate
        && matches!(op.mnemonic, "LDA" | "LDX" | "LDY")
    {
        line.bytes.get(1).copied()
    } else {
        None
    }
}

/// Pairs immediate load instructions into 16-bit low/high (`[`) or high/low (`]`) address operands.
fn handle_lo_hi_packing(ctx: &mut ActionContext<'_>, lo_first: bool) {
    let mut indices = Vec::new();
    if let Some(start) = ctx.view.selection_start {
        let end = ctx.view.cursor_index;
        let (low, high) = (start.min(end), start.max(end));
        indices.extend(low..=high);
    } else {
        indices.push(ctx.view.cursor_index);
    }

    if indices.len() == 1 {
        let idx = indices[0];
        if idx + 1 < ctx.state.disassembly.len() {
            indices.push(idx + 1);
        }
    }

    let mut batch_commands = Vec::new();
    let mut i = 0;
    let mut last_target = 0;

    while i < indices.len() {
        let idx1 = indices[i];
        let val1 = ctx
            .state
            .disassembly
            .get(idx1)
            .and_then(extract_immediate_load_byte);

        if let Some(v1) = val1 {
            let mut j = i + 1;
            let mut found_match = None;
            while j < indices.len() {
                let idx2 = indices[j];
                if let Some(v2) = ctx
                    .state
                    .disassembly
                    .get(idx2)
                    .and_then(extract_immediate_load_byte)
                {
                    found_match = Some((j, idx2, v2));
                    break;
                }
                j += 1;
            }

            if let Some((match_idx, idx2, v2)) = found_match {
                let (lo, hi) = if lo_first { (v1, v2) } else { (v2, v1) };
                let target = (u16::from(hi) << 8) | u16::from(lo);
                last_target = target;

                let Some(off1) = ctx.state.disassembly[idx1].file_offset else {
                    i += 1;
                    continue;
                };
                let Some(off2) = ctx.state.disassembly[idx2].file_offset else {
                    i += 1;
                    continue;
                };
                let loc1 = Location::Offset(off1);
                let loc2 = Location::Offset(off2);

                let fmt1 = if lo_first {
                    ImmediateFormat::LowByte(Addr(target))
                } else {
                    ImmediateFormat::HighByte(Addr(target))
                };
                let fmt2 = if lo_first {
                    ImmediateFormat::HighByte(Addr(target))
                } else {
                    ImmediateFormat::LowByte(Addr(target))
                };

                // Route through `build_set_immediate_format_commands_at` so any stale non-matching
                // Tier 1 `operand_offset` on `loc1` or `loc2` clears atomically in the same batch.
                batch_commands.extend(ctx.state.build_set_immediate_format_commands_at(
                    loc1,
                    Some(fmt1),
                    None,
                ));
                batch_commands.extend(ctx.state.build_set_immediate_format_commands_at(
                    loc2,
                    Some(fmt2),
                    None,
                ));

                i = match_idx + 1;
            } else {
                i += 1;
            }
        } else {
            i += 1;
        }
    }

    if !batch_commands.is_empty() {
        ctx.preserve_cursor(|c| {
            let batch = Command::Batch(batch_commands);
            batch.apply(c.state);
            let outcome = c.state.perform_analysis();
            let final_cmd = Command::Batch(vec![batch, outcome.command]);
            c.state.push_command(final_cmd);

            c.view.clear_all_selections();
        });

        ctx.events.push(CoreEvent::StatusMessage(format!(
            "Packed Lo/Hi address for ${last_target:04X}"
        )));
        ctx.events.push(CoreEvent::StateChanged);
        ctx.events.push(CoreEvent::ViewChanged);
    } else if ctx.view.selection_start.is_none() {
        let idx = ctx.view.cursor_index;
        if let Some(line) = ctx.state.disassembly.get(idx)
            && let Some(known_byte) = extract_immediate_load_byte(line)
        {
            let location = ctx.state.line_location(line);
            ctx.events
                .push(CoreEvent::DialogRequested(DialogType::CompleteAddress {
                    known_byte,
                    lo_first,
                    address: line.address,
                    location,
                }));
        } else {
            ctx.events
                .push(CoreEvent::StatusMessage("No Lo/Hi pairs found".to_string()));
        }
    } else {
        ctx.events
            .push(CoreEvent::StatusMessage("No Lo/Hi pairs found".to_string()));
    }
}

/// Cycles the immediate operand format on the current line. Calls
/// [`AppState::apply_immediate_format_at`](AppState::apply_immediate_format_at) to clear
/// any stale Tier 1 `operand_offset` in the same undo batch.
fn cycle_immediate_format(ctx: &mut ActionContext<'_>, forward: bool) {
    use crate::state::types::ImmediateFormat;
    if let Some(line) = ctx.state.disassembly.get(ctx.view.cursor_index) {
        if line.file_offset.is_none() || ctx.state.is_line_non_addressable(line) {
            return;
        }

        let formats = [
            ImmediateFormat::Hex,
            ImmediateFormat::InvertedHex,
            ImmediateFormat::Decimal,
            ImmediateFormat::NegativeDecimal,
            ImmediateFormat::Binary,
            ImmediateFormat::InvertedBinary,
        ];

        let loc = ctx.state.line_location(line);
        let current_fmt = ctx
            .state
            .annotations
            .get(loc)
            .and_then(|e| e.immediate_format)
            .unwrap_or(ImmediateFormat::Hex);

        let current_idx = formats.iter().position(|&f| f == current_fmt).unwrap_or(0);

        let new_idx = if forward {
            (current_idx + 1) % formats.len()
        } else {
            (current_idx + formats.len() - 1) % formats.len()
        };

        let new_fmt = formats[new_idx];
        ctx.preserve_cursor(|c| {
            c.state.apply_immediate_format_at(loc, Some(new_fmt));
        });

        ctx.events.push(CoreEvent::StatusMessage(format!(
            "Immediate format: {new_fmt:?}"
        )));
        ctx.events.push(CoreEvent::StateChanged);
        ctx.events.push(CoreEvent::ViewChanged);
    }
}

/// Toggles the collapsed state of the target block in `Blocks` view or `Disassembly` view.
fn toggle_collapsed_block(ctx: &mut ActionContext<'_>) {
    // In the Blocks pane (`Ctrl+K`), resolve the block from `blocks_selected_index`.
    // This targets the highlighted block even when `sync_blocks_view` is disabled.
    let block_info = if ctx.view.active_pane == ActivePane::Blocks {
        let blocks = ctx.state.blocks_view_items();
        let idx = ctx.view.blocks_selected_index.unwrap_or(0);
        if let Some(&BlockItem::Block {
            start,
            end,
            file_start,
            file_end,
            ..
        }) = blocks.get(idx)
        {
            Some(((file_start, file_end), start, end))
        } else {
            None
        }
    } else {
        ctx.state
            .disassembly
            .get(ctx.view.cursor_index)
            .and_then(|line| line.file_offset)
            .and_then(|off| ctx.state.block_range_at_offset(off))
            .map(|span| {
                (
                    (span.start, span.end),
                    ctx.state
                        .address_map
                        .offset_to_addr(span.start)
                        .unwrap_or_else(|| ctx.state.address_map.physical_addr(span.start)),
                    ctx.state
                        .address_map
                        .offset_to_addr(span.end)
                        .unwrap_or_else(|| ctx.state.address_map.physical_addr(span.end)),
                )
            })
    };

    if let Some((range, start_addr, end_addr)) = block_info {
        let is_collapsed = ctx.state.collapsed_blocks.contains(&range);
        let command = if is_collapsed {
            Command::UncollapseBlock { range }
        } else {
            Command::CollapseBlock { range }
        };
        ctx.preserve_cursor(|c| {
            command.apply(c.state);
            c.state.push_command(command);
            c.state.disassemble();
        });
        let action_str = if is_collapsed {
            "Expanded"
        } else {
            "Collapsed"
        };
        ctx.events.push(CoreEvent::StatusMessage(format!(
            "{action_str} block ${:04X}-${:04X}",
            start_addr.0, end_addr.0
        )));
        ctx.events.push(CoreEvent::StateChanged);
        ctx.events.push(CoreEvent::ViewChanged);
    }
}

/// Opens the Address Region dialog (`Shift+R`) pre-populated from the enclosing region or selection.
fn handle_open_address_region_dialog(ctx: &mut ActionContext<'_>) {
    let existing = ctx
        .state
        .disassembly
        .get(ctx.view.cursor_index)
        .and_then(|line| match line.kind {
            DisassemblyLineKind::RegionStart(rid)
            | DisassemblyLineKind::RegionEnd(rid)
            | DisassemblyLineKind::PreLabel(rid) => ctx.state.address_map.region_by_id(rid),
            _ => line
                .file_offset
                .and_then(|off| ctx.state.address_map.region_at_offset(off)),
        })
        .cloned();

    let (file_start, file_end) = if let Some(ref region) = existing {
        (region.file_start, region.file_end)
    } else if ctx.view.is_visual_mode || ctx.view.selection_start.is_some() {
        let start_idx = ctx.view.selection_start.unwrap_or(ctx.view.cursor_index);
        let end_idx = ctx.view.cursor_index;
        let (min_idx, max_idx) = (start_idx.min(end_idx), start_idx.max(end_idx));
        ctx.state
            .disassembly
            .get(min_idx..=max_idx)
            .and_then(|slice| slice_byte_offset_range(ctx.state, slice))
            .map_or((0, ctx.state.raw_data.len().min(1)), |r| (r.start, r.end))
    } else if let Some(line) = ctx.state.disassembly.get(ctx.view.cursor_index)
        && let Some(off) = line.file_offset
    {
        let end = off
            .saturating_add(line.bytes.len().max(1))
            .min(ctx.state.raw_data.len());
        (off, end)
    } else {
        (0, ctx.state.raw_data.len().min(1))
    };

    let status_msg = match existing.as_ref() {
        Some(region) if region.kind == RegionKind::NonAddressable => {
            "Edit Non-Addressable Region".to_string()
        }
        Some(_) => "Edit Relocated Region".to_string(),
        None => "Relocate Block (Pseudo-PC)".to_string(),
    };
    ctx.events
        .push(CoreEvent::DialogRequested(DialogType::AddressRegion {
            existing,
            file_start,
            file_end,
        }));
    ctx.events.push(CoreEvent::StatusMessage(status_msg));
}

/// Applies `cmd`, re-runs analysis, and pushes one undoable batch.
fn apply_region_command_and_analyze(
    ctx: &mut ActionContext<'_>,
    cmd: Command,
    status_message: String,
) {
    ctx.preserve_cursor(|c| {
        c.state.apply_command_with_analysis(cmd);
        c.view.clear_all_selections();
    });
    ctx.events.push(CoreEvent::StatusMessage(status_message));
    ctx.events.push(CoreEvent::StateChanged);
    ctx.events.push(CoreEvent::ViewChanged);
}

/// Validates and adds an explicit [`AddressRegion`].
fn handle_add_address_region(
    ctx: &mut ActionContext<'_>,
    region: &AddressRegion,
) -> Result<(), CoreError> {
    let mut candidate = region.clone();
    if candidate.id == RegionId(0) {
        candidate.id = ctx.state.address_map.next_region_id();
    }
    let desc = match candidate.kind {
        RegionKind::Relocated { runtime_origin } => format!(
            "Added relocated region R{} (+${:04X}..+${:04X} -> ${:04X})",
            candidate.id.0, candidate.file_start, candidate.file_end, runtime_origin.0
        ),
        RegionKind::NonAddressable => format!(
            "Added non-addressable region R{} (+${:04X}..+${:04X})",
            candidate.id.0, candidate.file_start, candidate.file_end
        ),
    };
    let cmd = ctx.state.create_add_region_command(candidate)?;
    apply_region_command_and_analyze(ctx, cmd, desc);
    Ok(())
}

/// Validates and updates an existing [`AddressRegion`].
fn handle_update_address_region(
    ctx: &mut ActionContext<'_>,
    region: &AddressRegion,
) -> Result<(), CoreError> {
    let cmd = ctx.state.create_update_region_command(region.clone())?;
    let msg = format!("Updated address region R{}", region.id.0);
    apply_region_command_and_analyze(ctx, cmd, msg);
    Ok(())
}

/// Removes an explicit [`AddressRegion`] and prunes dangling references cleanly.
fn handle_remove_address_region(
    ctx: &mut ActionContext<'_>,
    region_id: RegionId,
) -> Result<(), CoreError> {
    let cmd = ctx.state.create_remove_region_command(region_id)?;
    let msg = format!("Removed address region R{}", region_id.0);
    apply_region_command_and_analyze(ctx, cmd, msg);
    Ok(())
}

/// Sets or clears the physical storage `pre_label` on an [`AddressRegion`].
fn handle_set_region_pre_label(
    ctx: &mut ActionContext<'_>,
    region_id: RegionId,
    pre_label: Option<&str>,
) -> Result<(), CoreError> {
    let mut region = ctx
        .state
        .address_map
        .region_by_id(region_id)
        .cloned()
        .ok_or(AddressMapError::RegionNotFound(region_id))?;
    let normalized = ctx
        .state
        .validate_region_pre_label(pre_label, Some(region_id))?;
    if region.pre_label == normalized {
        return Ok(());
    }
    let msg = match normalized.as_deref() {
        Some(name) => format!("Set pre-label '{name}' on R{}", region_id.0),
        None => format!("Cleared pre-label on R{}", region_id.0),
    };
    region.pre_label = normalized;
    let cmd = ctx.state.create_update_region_command(region)?;
    apply_region_command_and_analyze(ctx, cmd, msg);
    Ok(())
}

/// Pins or clears `target_region` on an instruction/data `site` [`Location`].
fn handle_set_target_region(
    ctx: &mut ActionContext<'_>,
    site: Location,
    target: Option<TargetSpace>,
) {
    if let Err(err) = ctx.state.validate_target_region_pin(site, target) {
        ctx.events.push(CoreEvent::StatusMessage(err));
        return;
    }
    let cmd = ctx.state.create_set_target_region_command(site, target);
    let msg = match target {
        Some(TargetSpace::Base) => "Pinned target region to Base Space".to_string(),
        Some(TargetSpace::Region(rid)) => format!("Pinned target region to R{}", rid.0),
        None => "Cleared target region pin".to_string(),
    };
    apply_region_command_and_analyze(ctx, cmd, msg);
}

impl DomainActionHandler for DisassemblyActionHandler {
    fn handle_action(
        &self,
        action: &AppAction,
        ctx: &mut ActionContext<'_>,
    ) -> Result<bool, CoreError> {
        match action {
            AppAction::Analyze => {
                let mut msg = String::new();
                ctx.preserve_cursor(|c| {
                    let outcome = c.state.perform_analysis();
                    c.state.push_command(outcome.command);
                    msg = outcome.status_message;
                });
                ctx.events.push(CoreEvent::StatusMessage(msg));
                ctx.events.push(CoreEvent::StateChanged);
                ctx.events.push(CoreEvent::ViewChanged);
                Ok(true)
            }
            AppAction::Undo => {
                let mut msg = String::new();
                ctx.preserve_cursor(|c| {
                    msg = c.state.undo_last_command();
                });
                ctx.events.push(CoreEvent::StatusMessage(msg));
                ctx.events.push(CoreEvent::StateChanged);
                ctx.events.push(CoreEvent::ViewChanged);
                Ok(true)
            }
            AppAction::Redo => {
                let mut msg = String::new();
                ctx.preserve_cursor(|c| {
                    msg = c.state.redo_last_command();
                });
                ctx.events.push(CoreEvent::StatusMessage(msg));
                ctx.events.push(CoreEvent::StateChanged);
                ctx.events.push(CoreEvent::ViewChanged);
                Ok(true)
            }
            AppAction::Code => {
                apply_block_type(ctx, BlockType::Code);
                Ok(true)
            }
            AppAction::Byte => {
                apply_block_type(ctx, BlockType::DataByte);
                Ok(true)
            }
            AppAction::Word => {
                apply_block_type(ctx, BlockType::DataWord);
                Ok(true)
            }
            AppAction::Address => {
                apply_block_type(ctx, BlockType::Address);
                Ok(true)
            }
            AppAction::PetsciiText => {
                apply_block_type(ctx, BlockType::PetsciiText);
                Ok(true)
            }
            AppAction::ScreencodeText => {
                apply_block_type(ctx, BlockType::ScreencodeText);
                Ok(true)
            }
            AppAction::Undefined => {
                apply_block_type(ctx, BlockType::Undefined);
                Ok(true)
            }
            AppAction::SetLoHiAddress => {
                apply_block_type(ctx, BlockType::LoHiAddress);
                Ok(true)
            }
            AppAction::SetHiLoAddress => {
                apply_block_type(ctx, BlockType::HiLoAddress);
                Ok(true)
            }
            AppAction::SetLoHiWord => {
                apply_block_type(ctx, BlockType::LoHiWord);
                Ok(true)
            }
            AppAction::SetHiLoWord => {
                apply_block_type(ctx, BlockType::HiLoWord);
                Ok(true)
            }
            AppAction::SetExternalFile => {
                apply_block_type(ctx, BlockType::ExternalFile);
                Ok(true)
            }
            AppAction::DisassembleAddress => {
                let Some(line) = ctx.state.disassembly.get(ctx.view.cursor_index) else {
                    ctx.events.push(CoreEvent::StatusMessage(
                        "Invalid cursor position".to_string(),
                    ));
                    return Ok(true);
                };
                let Some(start_offset) = line.file_offset else {
                    ctx.events.push(CoreEvent::StatusMessage(
                        "Cannot disassemble non-binary line".to_string(),
                    ));
                    return Ok(true);
                };
                if ctx.state.is_line_non_addressable(line) {
                    ctx.events.push(CoreEvent::StatusMessage(
                        "Cannot disassemble Non-Addressable bytes".to_string(),
                    ));
                    return Ok(true);
                }
                let addr = line.address;
                let ranges = analyzer::flow_analyze_from_offset(ctx.state, start_offset);
                let mut commands = Vec::new();
                for range in ranges {
                    let Some(slice) = ctx.state.block_types.get(range.start..range.end) else {
                        continue;
                    };
                    let old_types = slice.to_vec();
                    commands.push(Command::SetBlockType {
                        range,
                        new_type: BlockType::Code,
                        old_types,
                    });
                }
                if !commands.is_empty() {
                    let batch = Command::Batch(commands);
                    ctx.preserve_cursor(|c| {
                        c.state.apply_block_command_with_analysis(batch);
                    });

                    ctx.events.push(CoreEvent::StatusMessage(format!(
                        "Flow analyzed from ${:04X}",
                        addr.0
                    )));
                    ctx.events.push(CoreEvent::StateChanged);
                    ctx.events.push(CoreEvent::ViewChanged);
                } else {
                    ctx.events.push(CoreEvent::StatusMessage(format!(
                        "No new code found from ${:04X}",
                        addr.0
                    )));
                }
                Ok(true)
            }
            AppAction::Scope => {
                handle_add_scope(ctx);
                Ok(true)
            }
            AppAction::UpdateScope {
                old_start,
                new_start,
                new_end,
                label_update,
            } => {
                handle_update_scope(ctx, *old_start, *new_start, *new_end, label_update);
                Ok(true)
            }
            AppAction::NudgeScopeBoundary { expand } => {
                handle_nudge_scope_boundary(ctx, *expand);
                Ok(true)
            }
            AppAction::RemoveScope => {
                handle_remove_scope(ctx);
                Ok(true)
            }
            AppAction::OpenAddressRegionDialog => {
                handle_open_address_region_dialog(ctx);
                Ok(true)
            }
            AppAction::AddAddressRegion(region) => {
                handle_add_address_region(ctx, region)?;
                Ok(true)
            }
            AppAction::UpdateAddressRegion(region) => {
                handle_update_address_region(ctx, region)?;
                Ok(true)
            }
            AppAction::RemoveAddressRegion(region_id) => {
                handle_remove_address_region(ctx, *region_id)?;
                Ok(true)
            }
            AppAction::SetRegionPreLabel {
                region_id,
                pre_label,
            } => {
                handle_set_region_pre_label(ctx, *region_id, pre_label.as_deref())?;
                Ok(true)
            }
            AppAction::SetTargetRegion { site, target } => {
                handle_set_target_region(ctx, *site, *target);
                Ok(true)
            }
            AppAction::SetLabel => {
                handle_set_label(ctx);
                Ok(true)
            }
            AppAction::ApplyLabel {
                address,
                location,
                name,
                is_local,
            } => {
                handle_apply_label(ctx, *location, *address, name, *is_local);
                Ok(true)
            }
            AppAction::PackLoHiAddress => {
                handle_lo_hi_packing(ctx, true);
                Ok(true)
            }
            AppAction::PackHiLoAddress => {
                handle_lo_hi_packing(ctx, false);
                Ok(true)
            }
            AppAction::SideComment => {
                handle_comment_dialog(ctx, CommentKind::Side);
                Ok(true)
            }
            AppAction::LineComment => {
                handle_comment_dialog(ctx, CommentKind::Line);
                Ok(true)
            }
            AppAction::ApplyComment {
                address,
                location,
                text,
                kind,
            } => {
                handle_apply_comment(ctx, *location, *address, text, *kind);
                Ok(true)
            }
            AppAction::ApplyEnumUsage {
                address,
                location,
                enum_name,
            } => {
                handle_apply_enum_usage(ctx, *location, *address, enum_name.as_deref());
                Ok(true)
            }
            AppAction::ApplyEnumDialog => {
                if let Some(line) = ctx.state.disassembly.get(ctx.view.cursor_index)
                    && let Some(offset) = line.file_offset
                    && !ctx.state.is_line_non_addressable(line)
                    && offset < ctx.state.block_types.len()
                {
                    let current_type = ctx.state.block_types[offset];
                    let value = match current_type {
                        BlockType::DataWord => {
                            if offset + 1 < ctx.state.raw_data.len() {
                                let low = ctx.state.raw_data[offset];
                                let high = ctx.state.raw_data[offset + 1];
                                u16::from(high) << 8 | u16::from(low)
                            } else {
                                u16::from(ctx.state.raw_data[offset])
                            }
                        }
                        _ => {
                            if let Some(opcode) = &line.opcode {
                                if opcode.mode == AddressingMode::Immediate && line.bytes.len() >= 2
                                {
                                    u16::from(line.bytes[1])
                                } else {
                                    u16::from(ctx.state.raw_data[offset])
                                }
                            } else {
                                u16::from(ctx.state.raw_data[offset])
                            }
                        }
                    };
                    ctx.events
                        .push(CoreEvent::DialogRequested(DialogType::ApplyEnum {
                            address: line.address,
                            location: Location::Offset(offset),
                            value,
                        }));
                    ctx.events
                        .push(CoreEvent::StatusMessage("Apply Enum".to_string()));
                }
                Ok(true)
            }
            AppAction::ManageEnums => {
                ctx.events
                    .push(CoreEvent::DialogRequested(DialogType::ManageEnums));
                ctx.events
                    .push(CoreEvent::StatusMessage("Manage Enums".to_string()));
                Ok(true)
            }
            AppAction::ApplyEnumDefinition {
                name,
                definition,
                rename_from,
            } => {
                ctx.preserve_cursor(|c| {
                    let command = c.state.create_apply_project_enum_command(
                        name,
                        definition.clone(),
                        rename_from.as_deref(),
                    );
                    command.apply(c.state);
                    c.state.push_command(command);
                    c.state.disassemble();
                });
                ctx.events
                    .push(CoreEvent::StatusMessage(if definition.is_none() {
                        format!("Deleted project enum '{name}'")
                    } else {
                        format!("Saved project enum '{name}'")
                    }));
                ctx.events.push(CoreEvent::StateChanged);
                ctx.events.push(CoreEvent::ViewChanged);
                Ok(true)
            }
            AppAction::ApplyGlobalEnumDefinition {
                name,
                definition,
                rename_from,
            } => {
                let mut status_msg = String::new();
                ctx.preserve_cursor(|c| {
                    let is_rename = rename_from
                        .as_deref()
                        .is_some_and(|old_name| old_name != name);
                    let old_name_ref = rename_from.as_deref().unwrap_or(name);
                    let old_def = c.state.user_global_enums.get(old_name_ref).cloned();

                    if let Some(mut def) = definition.clone() {
                        if is_rename {
                            def.source_file = None;
                        }
                        match assets::save_global_enum(&mut def) {
                            Ok(_) => {
                                c.state.user_global_enums.insert(name.clone(), def);
                                if is_rename && let Some(old_name) = rename_from.as_deref() {
                                    if let Err(err) =
                                        assets::delete_global_enum(old_name, old_def.as_ref())
                                    {
                                        log::warn!(
                                            "Failed to delete old global enum '{old_name}' after rename to '{name}': {err}"
                                        );
                                    }
                                    c.state.user_global_enums.remove(old_name);
                                }
                                status_msg = format!("Saved global enum '{name}'");
                            }
                            Err(e) => {
                                status_msg = format!("Failed to save global enum '{name}': {e}");
                            }
                        }
                    } else {
                        match assets::delete_global_enum(name, old_def.as_ref()) {
                            Ok(_) => {
                                c.state.user_global_enums.remove(name);
                                status_msg = format!("Deleted global enum '{name}'");
                            }
                            Err(e) => {
                                status_msg = format!("Failed to delete global enum '{name}': {e}");
                            }
                        }
                    }
                    c.state.disassemble();
                });
                ctx.events.push(CoreEvent::StatusMessage(status_msg));
                ctx.events.push(CoreEvent::StateChanged);
                ctx.events.push(CoreEvent::ViewChanged);
                Ok(true)
            }
            AppAction::ToggleBookmark => {
                if let Some(line) = ctx.state.disassembly.get(ctx.view.cursor_index) {
                    if line.external_label_address.is_none()
                        && !matches!(
                            line.kind,
                            DisassemblyLineKind::RegionStart(_)
                                | DisassemblyLineKind::RegionEnd(_)
                                | DisassemblyLineKind::PreLabel(_)
                                | DisassemblyLineKind::HeaderComment
                        )
                        && line.file_offset.is_some()
                    {
                        let address =
                            line.address_at_sub_index(ctx.state, ctx.view.sub_cursor_index);
                        let loc = line.location_at_sub_index(ctx.state, ctx.view.sub_cursor_index);
                        let is_non_addressable = ctx.state.is_line_non_addressable(line);
                        let is_bookmarked = ctx
                            .state
                            .annotations
                            .get(loc)
                            .and_then(|e| e.bookmark.as_ref())
                            .is_some();

                        ctx.state.set_bookmark_at(
                            loc,
                            if is_bookmarked {
                                None
                            } else {
                                Some("Bookmark".to_string())
                            },
                        );

                        let label = if is_non_addressable {
                            format!("+${:04X}", loc.offset().unwrap_or(0))
                        } else {
                            format!("${address:04X}")
                        };
                        let msg = if is_bookmarked {
                            format!("Bookmark removed at {label}")
                        } else {
                            format!("Bookmark set at {label}")
                        };
                        ctx.events.push(CoreEvent::StatusMessage(msg));
                        ctx.events.push(CoreEvent::StateChanged);
                    } else {
                        ctx.events.push(CoreEvent::StatusMessage(
                            "Cannot bookmark external or synthetic line".to_string(),
                        ));
                    }
                }
                Ok(true)
            }
            AppAction::ListBookmarks => {
                ctx.events
                    .push(CoreEvent::DialogRequested(DialogType::Bookmarks));
                Ok(true)
            }
            AppAction::ExcludeExternalAddress => {
                if let Some(line) = ctx.state.disassembly.get(ctx.view.cursor_index)
                    && let Some(ext_addr) = line.external_label_address
                {
                    let ext_loc = ctx.state.line_location(line);
                    if ctx.state.user_excluded_addresses.contains(&ext_loc) {
                        ctx.events.push(CoreEvent::StatusMessage(format!(
                            "${ext_addr:04X} is already excluded"
                        )));
                    } else {
                        let old_labels = ctx.state.labels.clone();
                        let old_cross_refs = ctx.state.cross_refs.clone();
                        let command = Command::SetUserExcludedAddress {
                            location: ext_loc,
                            add: true,
                            old_labels,
                            old_cross_refs,
                        };
                        ctx.preserve_cursor(|c| {
                            command.apply(c.state);
                            c.state.push_command(command);
                        });
                        ctx.events.push(CoreEvent::StatusMessage(format!(
                            "Excluded ${ext_addr:04X} from analysis"
                        )));
                        ctx.events.push(CoreEvent::StateChanged);
                        ctx.events.push(CoreEvent::ViewChanged);
                    }
                }
                Ok(true)
            }
            AppAction::NextImmediateFormat => {
                cycle_immediate_format(ctx, true);
                Ok(true)
            }
            AppAction::PreviousImmediateFormat => {
                cycle_immediate_format(ctx, false);
                Ok(true)
            }
            AppAction::ChangeOrigin => {
                ctx.events
                    .push(CoreEvent::DialogRequested(DialogType::Origin));
                ctx.events
                    .push(CoreEvent::StatusMessage("Change Origin...".to_string()));
                Ok(true)
            }
            AppAction::ApplyOrigin(new_origin) => {
                let old_origin = ctx.state.origin();
                let cmd_origin = Command::ChangeOrigin {
                    new_origin: *new_origin,
                    old_origin,
                };
                let saved_index = ctx.view.cursor_index;
                cmd_origin.apply(ctx.state);
                let outcome = ctx.state.perform_analysis();
                ctx.state
                    .push_command(Command::Batch(vec![cmd_origin, outcome.command]));
                let max_idx = ctx.state.disassembly.len().saturating_sub(1);
                ctx.view.cursor_index = saved_index.min(max_idx);
                ctx.events.push(CoreEvent::StatusMessage(format!(
                    "Origin changed to ${:04X}",
                    new_origin.0
                )));
                ctx.events.push(CoreEvent::StateChanged);
                ctx.events.push(CoreEvent::ViewChanged);
                Ok(true)
            }
            AppAction::ToggleCollapsedBlock => {
                toggle_collapsed_block(ctx);
                Ok(true)
            }
            AppAction::SymbolicOffsetDialog => {
                handle_symbolic_offset_dialog(ctx);
                Ok(true)
            }
            AppAction::NudgeSymbolicOffset { delta } => {
                handle_nudge_symbolic_offset(ctx, *delta);
                Ok(true)
            }
            AppAction::ApplySymbolicOffset {
                site_address,
                site_location,
                target_address,
                target_location,
                address_range,
                offset_range,
                input,
                is_global,
                is_zero_page_mode,
            } => {
                let submission = SymbolicOffsetSubmission {
                    site_address: *site_address,
                    site_location: *site_location,
                    target_address: *target_address,
                    target_location: *target_location,
                    address_range: *address_range,
                    offset_range: *offset_range,
                    input,
                    is_global: *is_global,
                    is_zero_page_mode: *is_zero_page_mode,
                };
                handle_apply_symbolic_offset(ctx, &submission);
                Ok(true)
            }
            _ => Ok(false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Core;
    use crate::state::actions::AppAction;
    use crate::state::types::Addr;
    use crate::state::{Label, SymbolicOffsetSuggestion};
    use crate::view_state::CoreViewState;

    #[test]
    fn test_pack_lo_hi_address_multi_line_selection() {
        let mut core = Core::new();
        // LDA #$88 ($A9, $88), NOP ($EA), LDA #$16 ($A9, $16)
        let prg = vec![0xA9, 0x88, 0xEA, 0xA9, 0x16];
        let _ = core.state.load_binary(Addr(0x1000), prg);
        core.state.block_types = vec![BlockType::Code; 5];
        core.state.disassemble();

        // Line 0 is at 0x1000 (LDA #$88), Line 1 is at 0x1002 (NOP), Line 2 is at 0x1003 (LDA #$16)
        core.view.selection_start = Some(0);
        core.view.cursor_index = 2;

        let events = core.apply_action(AppAction::PackLoHiAddress);

        assert!(
            events.iter().any(|e| matches!(e, CoreEvent::StateChanged)),
            "Events did not contain StateChanged: {events:?}"
        );
        assert_eq!(core.view.selection_start, None);

        // Immediate formats should be assigned: $1000 -> LowByte($1688), $1003 -> HighByte($1688)
        assert_eq!(
            core.state
                .annotations
                .get(Location::Offset(0))
                .and_then(|e| e.immediate_format),
            Some(ImmediateFormat::LowByte(Addr(0x1688)))
        );
        assert_eq!(
            core.state
                .annotations
                .get(Location::Offset(3))
                .and_then(|e| e.immediate_format),
            Some(ImmediateFormat::HighByte(Addr(0x1688)))
        );
    }

    #[test]
    fn test_pack_hi_lo_address_consecutive_lines() {
        let mut core = Core::new();
        // LDA #$16 ($A9, $16), LDA #$88 ($A9, $88)
        let prg = vec![0xA9, 0x16, 0xA9, 0x88];
        let _ = core.state.load_binary(Addr(0x1000), prg);
        core.state.block_types = vec![BlockType::Code; 4];
        core.state.disassemble();

        // Cursor on line 0 (LDA #$16), consecutive line 1 is LDA #$88
        core.view.cursor_index = 0;
        core.view.selection_start = None;

        let events = core.apply_action(AppAction::PackHiLoAddress);

        assert!(
            events.iter().any(|e| matches!(e, CoreEvent::StateChanged)),
            "Events did not contain StateChanged: {events:?}"
        );

        // HiLo address: first byte is High ($16), second is Low ($88) -> Target $1688
        assert_eq!(
            core.state
                .annotations
                .get(Location::Offset(0))
                .and_then(|e| e.immediate_format),
            Some(ImmediateFormat::HighByte(Addr(0x1688)))
        );
        assert_eq!(
            core.state
                .annotations
                .get(Location::Offset(2))
                .and_then(|e| e.immediate_format),
            Some(ImmediateFormat::LowByte(Addr(0x1688)))
        );
    }

    #[test]
    fn test_toggle_bookmark_on_mid_instruction_label_and_opcode_rows() {
        let mut core = Core::new();
        let prg = vec![0x4C, 0x00, 0x20]; // JMP $2000 at $1000..=$1002
        let _ = core.state.load_binary(Addr(0x1000), prg);
        core.state.block_types = vec![BlockType::Code; 3];
        core.state.labels.insert(
            Location::Offset(1),
            vec![Label {
                name: "mid_target".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::UserDefined,
            }],
        );
        core.state.disassemble();

        // Sub-index 0 is the mid-instruction label row for $1001
        core.view.cursor_index = 0;
        core.view.sub_cursor_index = 0;
        let _ = core.apply_action(AppAction::ToggleBookmark);
        assert!(
            core.state
                .annotations
                .get(Location::Offset(1))
                .and_then(|e| e.bookmark.as_ref())
                .is_some()
        );
        assert!(
            core.state
                .annotations
                .get(Location::Offset(0))
                .and_then(|e| e.bookmark.as_ref())
                .is_none()
        );

        // Toggle off at sub-index 0
        let _ = core.apply_action(AppAction::ToggleBookmark);
        assert!(
            core.state
                .annotations
                .get(Location::Offset(1))
                .and_then(|e| e.bookmark.as_ref())
                .is_none()
        );

        // Sub-index 1 is the main opcode row for $1000
        core.view.sub_cursor_index = 1;
        let _ = core.apply_action(AppAction::ToggleBookmark);
        assert!(
            core.state
                .annotations
                .get(Location::Offset(0))
                .and_then(|e| e.bookmark.as_ref())
                .is_some()
        );
        assert!(
            core.state
                .annotations
                .get(Location::Offset(1))
                .and_then(|e| e.bookmark.as_ref())
                .is_none()
        );
    }

    #[test]
    fn test_set_label_on_mid_instruction_sub_cursor_with_multiple_labels() {
        let mut core = Core::new();
        let prg = vec![0x4C, 0x00, 0x20]; // JMP $2000 at $1000..=$1002
        let _ = core.state.load_binary(Addr(0x1000), prg);
        core.state.block_types = vec![BlockType::Code; 3];
        core.state.labels.insert(
            Location::Offset(1),
            vec![
                Label {
                    name: "a1001".to_string(),
                    kind: LabelKind::Auto,
                    label_type: LabelType::AbsoluteAddress,
                },
                Label {
                    name: "user_1001".to_string(),
                    kind: LabelKind::User,
                    label_type: LabelType::UserDefined,
                },
            ],
        );
        core.state.labels.insert(
            Location::Offset(2),
            vec![Label {
                name: "user_1002".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::UserDefined,
            }],
        );
        core.state.disassemble();

        core.view.cursor_index = 0;

        // Sub-index 0 -> $1001
        core.view.sub_cursor_index = 0;
        let events0 = core.apply_action(AppAction::SetLabel);
        assert!(events0.iter().any(|e| matches!(
            e,
            CoreEvent::DialogRequested(DialogType::Label {
                address: Addr(0x1001),
                ..
            })
        )));

        // Sub-index 1 -> $1002 (NOT $1001 again!)
        core.view.sub_cursor_index = 1;
        let events1 = core.apply_action(AppAction::SetLabel);
        assert!(events1.iter().any(|e| matches!(
            e,
            CoreEvent::DialogRequested(DialogType::Label {
                address: Addr(0x1002),
                ..
            })
        )));

        // Sub-index 2 (opcode row) -> $1000
        core.view.sub_cursor_index = 2;
        let events2 = core.apply_action(AppAction::SetLabel);
        assert!(events2.iter().any(|e| matches!(
            e,
            CoreEvent::DialogRequested(DialogType::Label {
                address: Addr(0x1000),
                ..
            })
        )));
    }

    #[test]
    fn test_apply_label_duplicate_reports_error_without_state_change() {
        let mut core = Core::new();
        core.state
            .load_binary(Addr(0x1000), vec![0xEA, 0xEA])
            .expect("test binary should load");

        let events1 = core.apply_action(AppAction::ApplyLabel {
            address: Addr(0x1000),
            location: Location::Offset(0),
            name: "main_loop".to_string(),
            is_local: false,
        });
        assert!(events1.contains(&CoreEvent::StateChanged));

        let events2 = core.apply_action(AppAction::ApplyLabel {
            address: Addr(0x1001),
            location: Location::Offset(1),
            name: "main_loop".to_string(),
            is_local: false,
        });
        assert!(!events2.contains(&CoreEvent::StateChanged));
        assert!(!events2.contains(&CoreEvent::ViewChanged));
        assert!(
            events2.iter().any(
                |e| matches!(e, CoreEvent::StatusMessage(msg) if msg.contains("already exists"))
            )
        );
    }

    #[test]
    fn test_apply_block_type_on_collapsed_block_converts_entire_range() {
        let mut core = Core::new();
        core.state
            .load_binary(Addr(0x1000), vec![0xEA; 4])
            .expect("test binary should load");
        core.state.collapsed_blocks.push((0, 3));
        core.state.disassemble();

        core.view.active_pane = ActivePane::Disassembly;
        core.view.cursor_index = 0;

        core.apply_action(AppAction::Byte);
        assert_eq!(core.state.block_types, vec![BlockType::DataByte; 4]);
    }

    #[test]
    fn test_apply_origin_updates_analysis_and_emits_view_changed() {
        let mut core = Core::new();
        // BNE +1 ($D0, $01), NOP ($EA), RTS ($60)
        core.state
            .load_binary(Addr(0x1000), vec![0xD0, 0x01, 0xEA, 0x60])
            .expect("test binary should load");
        core.state.block_types = vec![BlockType::Code; 4];
        core.state.perform_analysis();
        assert!(core.state.labels.contains_key(&Location::Offset(3)));

        let events = core.apply_action(AppAction::ApplyOrigin(Addr(0x2000)));
        assert!(events.contains(&CoreEvent::StateChanged));
        assert!(events.contains(&CoreEvent::ViewChanged));
        assert_eq!(core.state.origin(), Addr(0x2000));
        assert!(
            core.state
                .labels
                .get(&Location::Offset(3))
                .is_some_and(|v| v.iter().any(|l| l.name == "r_2003"))
        );

        // Undo restores origin and prior labels
        core.apply_action(AppAction::Undo);
        assert_eq!(core.state.origin(), Addr(0x1000));
        assert!(
            core.state
                .labels
                .get(&Location::Offset(3))
                .is_some_and(|v| v.iter().any(|l| l.name == "r_1003"))
        );
    }

    #[test]
    fn test_nudge_scope_boundary_shrink_at_first_line_is_noop() {
        let mut core = Core::new();
        core.state
            .load_binary(Addr(0x1000), vec![0xEA, 0x60])
            .expect("test binary should load");
        core.state
            .annotations
            .update(Location::Offset(0), |e| e.scope = Some(0));
        core.state.disassemble();

        let undo_before = core.state.undo_stack.can_undo();
        core.view.cursor_index = core.state.line_index_for_address(Addr(0x1000)).unwrap_or(0);
        let events = core.apply_action(AppAction::NudgeScopeBoundary { expand: false });
        assert!(events.is_empty());
        assert_eq!(core.state.undo_stack.can_undo(), undo_before);
    }

    #[test]
    fn test_nudge_symbolic_offset_single_instruction_and_external_equate() {
        let mut core = Core::new();
        // $1000: STA $FC (85 FC)
        // $1002: LDA $101F,X (BD 1F 10)
        // $1005: LDA $FF,X (B5 FF) -> 2-byte ZeroPageX boundary test
        // $1007: LDA $FFFF,X (BD FF FF) -> 16-bit $FFFF boundary test
        // $100A: RTS (60)
        let mut prg = vec![0xEA; 0x28];
        prg[0..11].copy_from_slice(&[
            0x85, 0xFC, 0xBD, 0x1F, 0x10, 0xB5, 0xFF, 0xBD, 0xFF, 0xFF, 0x60,
        ]);
        core.state
            .load_binary(Addr(0x1000), prg)
            .expect("test binary should load");
        core.state.block_types = vec![BlockType::DataByte; 0x28];
        core.state.block_types[0..11].fill(BlockType::Code);
        core.state.labels.insert(
            Location::external_base(Addr(0x00FB)),
            vec![Label {
                name: "zp_ptr".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::UserDefined,
            }],
        );
        core.state.labels.insert(
            Location::Offset(0x20),
            vec![Label {
                name: "table".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::UserDefined,
            }],
        );
        core.state.settings.all_labels = true;
        core.state.perform_analysis();

        // 1. Nudge on $1002 (`LDA $101F,X`):
        //    delta: -1 -> Tier 1 `table - 1,x` (`base: $1020, offset: -1`)
        //    delta: +1 -> clears back to `None` (`offset == 0`)
        //    delta: +1 -> sets `offset: +1` (`base: $101E`)
        let idx_1002 = core
            .state
            .disassembly
            .iter()
            .position(|l| l.address == Addr(0x1002) && !l.bytes.is_empty())
            .expect("disassembly line at target address should exist");
        core.view.cursor_index = idx_1002;

        let ev_dec = core.apply_action(AppAction::NudgeSymbolicOffset { delta: -1 });
        assert!(ev_dec.contains(&CoreEvent::StateChanged));
        assert_eq!(
            core.state
                .annotations
                .get(Location::Offset(2))
                .and_then(|e| e.operand_offset),
            Some(SymbolicOffset {
                base: SymbolicOffsetBase::Location(Location::Offset(0x20)),
                offset: -1,
                radix: OffsetRadix::Decimal,
            })
        );
        let line_1002 = core
            .state
            .disassembly
            .iter()
            .find(|l| l.address == Addr(0x1002) && !l.bytes.is_empty())
            .expect("disassembly line at target address should exist");
        assert_eq!(line_1002.operand, "table - 1,x");

        core.view.cursor_index = core
            .state
            .disassembly
            .iter()
            .position(|l| l.address == Addr(0x1002) && !l.bytes.is_empty())
            .expect("disassembly line at target address should exist");
        core.apply_action(AppAction::NudgeSymbolicOffset { delta: 1 });
        assert_eq!(
            core.state
                .annotations
                .get(Location::Offset(2))
                .and_then(|e| e.operand_offset),
            None
        );

        core.view.cursor_index = core
            .state
            .disassembly
            .iter()
            .position(|l| l.address == Addr(0x1002) && !l.bytes.is_empty())
            .expect("disassembly line at target address should exist");
        core.apply_action(AppAction::NudgeSymbolicOffset { delta: 1 });
        assert_eq!(
            core.state
                .annotations
                .get(Location::Offset(2))
                .and_then(|e| e.operand_offset),
            Some(SymbolicOffset {
                base: SymbolicOffsetBase::Location(Location::Offset(0x1E)),
                offset: 1,
                radix: OffsetRadix::Decimal,
            })
        );

        // 2. Nudge on external equate `$00FC` (`zpa_FC = $fc`):
        //    delta: +1 sets Tier 2 `address_offset` (`zp_ptr + 1`) globally and removes `$00FC` from preamble!
        let ext_fc_idx = core
            .state
            .disassembly
            .iter()
            .position(|l| l.external_label_address == Some(Addr(0x00FC)))
            .expect("zpa_FC preamble equate must exist before nudge");
        core.view.cursor_index = ext_fc_idx;
        let ev_ext = core.apply_action(AppAction::NudgeSymbolicOffset { delta: 1 });
        assert!(ev_ext.contains(&CoreEvent::StateChanged));
        assert_eq!(
            core.state
                .annotations
                .get(Location::external_base(Addr(0x00FC)))
                .and_then(|e| e.address_offset),
            Some(SymbolicOffset {
                base: SymbolicOffsetBase::Location(Location::external_base(Addr(0x00FB))),
                offset: 1,
                radix: OffsetRadix::Decimal,
            })
        );
        assert!(
            core.state
                .disassembly
                .iter()
                .all(|l| l.external_label_address != Some(Addr(0x00FC))),
            "zpa_FC = $fc must be suppressed from preamble once Tier 2 address_offset is active"
        );
        let sta_fc_line = core
            .state
            .disassembly
            .iter()
            .find(|l| l.address == Addr(0x1000) && !l.bytes.is_empty())
            .expect("disassembly line at target address should exist");
        assert_eq!(sta_fc_line.operand, "zp_ptr + 1");

        // 3. Boundary guards:
        //    (a) 2-byte `LDA $FF,X` at `$1005` with `delta: -1` (`new_base = $0100 > $00FF`)
        let idx_zp_ff = core
            .state
            .disassembly
            .iter()
            .position(|l| l.address == Addr(0x1005) && !l.bytes.is_empty())
            .expect("disassembly line at target address should exist");
        core.view.cursor_index = idx_zp_ff;
        let ev_zp_oob = core.apply_action(AppAction::NudgeSymbolicOffset { delta: -1 });
        assert!(!ev_zp_oob.contains(&CoreEvent::StateChanged));
        assert!(
            ev_zp_oob.iter().any(
                |e| matches!(e, CoreEvent::StatusMessage(msg) if msg.contains("zero-page base"))
            )
        );
        assert_eq!(
            core.state
                .annotations
                .get(Location::Offset(5))
                .and_then(|e| e.operand_offset),
            None
        );

        //    (b) `LDA $FFFF,X` at `$1007` with `delta: -1` (`new_base = $10000` > `$FFFF`)
        let idx_ffff = core
            .state
            .disassembly
            .iter()
            .position(|l| l.address == Addr(0x1007) && !l.bytes.is_empty())
            .expect("disassembly line at target address should exist");
        core.view.cursor_index = idx_ffff;
        let ev_16_oob = core.apply_action(AppAction::NudgeSymbolicOffset { delta: -1 });
        assert!(!ev_16_oob.contains(&CoreEvent::StateChanged));
        assert!(
            ev_16_oob.iter().any(
                |e| matches!(e, CoreEvent::StatusMessage(msg) if msg.contains("$0000..=$FFFF"))
            )
        );
        assert_eq!(
            core.state
                .annotations
                .get(Location::Offset(7))
                .and_then(|e| e.operand_offset),
            None
        );
    }

    #[test]
    fn test_nudge_symbolic_offset_visual_selection_lohi_deduplication_and_relative_skip() {
        let mut core = Core::new();
        // $1000..=$1005: 3-entry `LoHiAddress` RTS dispatch table ($101F, $1023, $1027)
        //   lo bytes: 1F, 23, 27
        //   hi bytes: 10, 10, 10
        // $1006..=$100B: unrolled loop `LDA $101F,X` (BD 1F 10), `DEX` (CA), `BNE $1005` (D0 F9)
        let mut prg = vec![0xEA; 0x30];
        prg[0..6].copy_from_slice(&[0x1F, 0x23, 0x27, 0x10, 0x10, 0x10]);
        prg[6..12].copy_from_slice(&[0xBD, 0x1F, 0x10, 0xCA, 0xD0, 0xF9]);
        core.state
            .load_binary(Addr(0x1000), prg)
            .expect("test binary should load");
        core.state.block_types = vec![BlockType::Code; 0x30];
        core.state.block_types[0..6].fill(BlockType::LoHiAddress);
        for (addr, name) in [
            (Addr(0x1020), "sub_a"),
            (Addr(0x1024), "sub_b"),
            (Addr(0x1028), "sub_c"),
        ] {
            let loc = core.state.addr_to_location_fallback(addr);
            core.state.labels.insert(
                loc,
                vec![Label {
                    name: name.to_string(),
                    kind: LabelKind::User,
                    label_type: LabelType::Subroutine,
                }],
            );
        }
        core.state.perform_analysis();

        // Select from first-half `.byte <...` line ($1000) through `BNE $1005` ($100A),
        // spanning BOTH halves of the LoHiAddress table and the loop!
        let lo_idx = core
            .state
            .disassembly
            .iter()
            .position(|l| l.address == Addr(0x1000) && !l.bytes.is_empty())
            .expect("disassembly line at target address should exist");
        let bne_idx = core
            .state
            .disassembly
            .iter()
            .position(|l| l.address == Addr(0x100A) && !l.bytes.is_empty())
            .expect("disassembly line at target address should exist");

        core.view.is_visual_mode = true;
        core.view.selection_start = Some(lo_idx);
        core.view.cursor_index = bne_idx;

        // First `-1` nudge: each of the 3 LoHiAddress pairs + `LDA $101F,X` nudged ONCE (`offset == -1`)!
        let ev1 = core.apply_action(AppAction::NudgeSymbolicOffset { delta: -1 });
        assert!(ev1.contains(&CoreEvent::StateChanged));

        for (site, expected_base) in [
            (Location::Offset(0), Location::Offset(0x20)),
            (Location::Offset(1), Location::Offset(0x24)),
            (Location::Offset(2), Location::Offset(0x28)),
            (Location::Offset(6), Location::Offset(0x20)),
        ] {
            assert_eq!(
                core.state
                    .annotations
                    .get(site)
                    .and_then(|e| e.operand_offset),
                Some(SymbolicOffset {
                    base: SymbolicOffsetBase::Location(expected_base),
                    offset: -1,
                    radix: OffsetRadix::Decimal,
                }),
                "Expected single -1 nudge at {site:?}"
            );
        }

        // Second-half bytes ($1003..=$1005), DEX ($1009), and BNE ($100A) must remain unannotated!
        for untouched in [
            Location::Offset(3),
            Location::Offset(4),
            Location::Offset(5),
            Location::Offset(9),
            Location::Offset(0xA),
        ] {
            assert_eq!(
                core.state
                    .annotations
                    .get(untouched)
                    .and_then(|e| e.operand_offset),
                None,
                "{untouched:?} must not receive an operand_offset"
            );
        }

        // Visual selection MUST remain active so a second `-1` nudge advances offsets to `-2`!
        assert!(core.view.is_visual_mode);
        assert!(core.view.selection_start.is_some());

        let ev2 = core.apply_action(AppAction::NudgeSymbolicOffset { delta: -1 });
        assert!(ev2.contains(&CoreEvent::StateChanged));
        for (site, expected_base) in [
            (Location::Offset(0), Location::Offset(0x21)),
            (Location::Offset(1), Location::Offset(0x25)),
            (Location::Offset(2), Location::Offset(0x29)),
            (Location::Offset(6), Location::Offset(0x21)),
        ] {
            assert_eq!(
                core.state
                    .annotations
                    .get(site)
                    .and_then(|e| e.operand_offset),
                Some(SymbolicOffset {
                    base: SymbolicOffsetBase::Location(expected_base),
                    offset: -2,
                    radix: OffsetRadix::Decimal,
                }),
                "Expected -2 offset after second nudge at {site:?}"
            );
        }
    }

    #[test]
    fn test_symbolic_offset_dialog_auto_suggest_and_set_label_prefill() {
        let mut core = Core::new();
        // $1000: STA $FC (85 FC)
        // $1002..=$1003: 1-entry LoHiAddress table ($C0FF -> FF C0)
        // $1004: NOP (EA) -> unsupported implied instruction
        // $1005..=$1006: internal struct bytes ($1005 = "struct_base", $1006 = struct_base + 1)
        let prg = vec![0x85, 0xFC, 0xFF, 0xC0, 0xEA, 0x00, 0x00];
        core.state
            .load_binary(Addr(0x1000), prg)
            .expect("test binary should load");
        core.state.block_types = vec![
            BlockType::Code,
            BlockType::Code,
            BlockType::LoHiAddress,
            BlockType::LoHiAddress,
            BlockType::Code,
            BlockType::DataByte,
            BlockType::DataByte,
        ];
        core.state.settings.bytes_per_line = 1;
        core.state.labels.insert(
            Location::external_base(Addr(0x00FB)),
            vec![Label {
                name: "zp_ptr".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::UserDefined,
            }],
        );
        core.state.labels.insert(
            Location::external_base(Addr(0xC100)),
            vec![Label {
                name: "sub_C100".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::Subroutine,
            }],
        );
        core.state.labels.insert(
            Location::Offset(5),
            vec![Label {
                name: "struct_base".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::UserDefined,
            }],
        );
        core.state.perform_analysis();

        // 1. `STA $FC` at `$1000` -> suggests `"zp_ptr + 1"` with `is_global == true`.
        core.view.cursor_index = core
            .state
            .disassembly
            .iter()
            .position(|l| l.address == Addr(0x1000) && !l.bytes.is_empty())
            .expect("disassembly line at target address should exist");
        let ev_sta = core.apply_action(AppAction::SymbolicOffsetDialog);
        assert!(ev_sta.iter().any(|e| matches!(
            e,
            CoreEvent::DialogRequested(DialogType::SymbolicOffset {
                site_address: Some(Addr(0x1000)),
                target_address: Addr(0x00FC),
                initial_input,
                is_global: true,
                lock_global: false,
                is_zero_page_mode: true,
                ..
            }) if initial_input == "zp_ptr + 1"
        )));

        // 2. `LoHiAddress` `$C0FF` at `$1002` -> suggests `"sub_C100 - 1"` with `is_global == false`.
        core.view.cursor_index = core
            .state
            .disassembly
            .iter()
            .position(|l| l.address == Addr(0x1002) && !l.bytes.is_empty())
            .expect("disassembly line at target address should exist");
        let ev_lohi = core.apply_action(AppAction::SymbolicOffsetDialog);
        assert!(ev_lohi.iter().any(|e| matches!(
            e,
            CoreEvent::DialogRequested(DialogType::SymbolicOffset {
                site_address: Some(Addr(0x1002)),
                target_address: Addr(0xC0FF),
                initial_input,
                is_global: false,
                lock_global: false,
                is_zero_page_mode: false,
                ..
            }) if initial_input == "sub_C100 - 1"
        )));

        // 3. Unsupported implied `NOP` at `$1004` emits informative StatusMessage without opening dialog.
        core.view.cursor_index = core
            .state
            .disassembly
            .iter()
            .position(|l| l.address == Addr(0x1004) && !l.bytes.is_empty())
            .expect("disassembly line at target address should exist");
        let ev_nop = core.apply_action(AppAction::SymbolicOffsetDialog);
        assert!(
            !ev_nop
                .iter()
                .any(|e| matches!(e, CoreEvent::DialogRequested(_)))
        );
        assert!(ev_nop.iter().any(
            |e| matches!(e, CoreEvent::StatusMessage(msg) if msg.contains("no address operand"))
        ));

        // 4. `SetLabel` prefill when Tier 2 `address_offset` is active (both internal `$1006` and external `$00FC`).
        core.state.apply_address_offsets(
            &[(
                Addr(0x1006),
                Some(SymbolicOffset {
                    base: SymbolicOffsetBase::Location(Location::Offset(5)),
                    offset: 1,
                    radix: OffsetRadix::Decimal,
                }),
            )],
            None,
        );
        core.view.cursor_index = core
            .state
            .disassembly
            .iter()
            .position(|l| l.address == Addr(0x1006) && !l.bytes.is_empty())
            .expect("disassembly line at target address should exist");
        let ev_lbl_internal = core.apply_action(AppAction::SetLabel);
        assert!(ev_lbl_internal.iter().any(|e| matches!(
            e,
            CoreEvent::DialogRequested(DialogType::Label {
                address: Addr(0x1006),
                initial_name,
                is_local: false,
                ..
            }) if initial_name == "struct_base + 1"
        )));

        // Also verify external `$00FC` row when Tier 2 `zp_ptr + 1` is active on an external equate line.
        core.state
            .annotations
            .update(Location::external_base(Addr(0x00FC)), |e| {
                e.address_offset = Some(SymbolicOffset {
                    base: SymbolicOffsetBase::Location(Location::external_base(Addr(0x00FB))),
                    offset: 1,
                    radix: OffsetRadix::Decimal,
                });
            });
        core.state.disassembly.insert(
            0,
            DisassemblyLine {
                address: Addr(0x00FC),
                bytes: Vec::new(),
                mnemonic: String::new(),
                operand: String::new(),
                comment: String::new(),
                line_comment: None,
                label: Some("zpa_FC".to_string()),
                opcode: None,
                show_bytes: false,
                target_address: None,
                external_label_address: Some(Addr(0x00FC)),
                is_collapsed: false,
                kind: DisassemblyLineKind::ExternalEquate(Addr(0x00FC)),
                file_offset: None,
                region_id: None,
            },
        );
        core.view.cursor_index = 0;
        let ev_lbl_fc = core.apply_action(AppAction::SetLabel);
        assert!(ev_lbl_fc.iter().any(|e| matches!(
            e,
            CoreEvent::DialogRequested(DialogType::Label {
                address: Addr(0x00FC),
                initial_name,
                is_local: false,
                is_external: true,
                ..
            }) if initial_name == "zp_ptr + 1"
        )));
    }

    #[test]
    fn test_apply_symbolic_offset_struct_range_split_pair_clear_and_immediate_format_cleanup() {
        let mut core = Core::new();
        // $1000: LDA #$FF (A9 FF) -> LowByte($C0FF) + Tier 1 `sub_C100 - 1`
        // $1002: STA $FC (85 FC) -> shadowing Tier 1 test when ApplyLabel sets Tier 2 on $00FC
        // $1004..=$1005: LoHiAddress pair ($C0FF) with legacy Tier 1 on second half $1005
        // $1006..=$1009: 4-byte DataByte struct (`player` at $1006, fields at $1007..=$1009)
        let prg = vec![0xA9, 0xFF, 0x85, 0xFC, 0xFF, 0xC0, 0x01, 0x02, 0x03, 0x04];
        core.state
            .load_binary(Addr(0x1000), prg)
            .expect("test binary should load");
        core.state.block_types = vec![
            BlockType::Code,
            BlockType::Code,
            BlockType::Code,
            BlockType::Code,
            BlockType::LoHiAddress,
            BlockType::LoHiAddress,
            BlockType::DataByte,
            BlockType::DataByte,
            BlockType::DataByte,
            BlockType::DataByte,
        ];
        for (addr, name) in [
            (Addr(0x00FA), "zp_alt"),
            (Addr(0x00FB), "zp_ptr"),
            (Addr(0xC100), "sub_C100"),
            (Addr(0x1006), "player"),
        ] {
            let loc = core.state.addr_to_location_fallback(addr);
            core.state.labels.insert(
                loc,
                vec![Label {
                    name: name.to_string(),
                    kind: LabelKind::User,
                    label_type: LabelType::UserDefined,
                }],
            );
        }
        core.state.apply_immediate_format_with_offset(
            Addr(0x1000),
            Some(ImmediateFormat::LowByte(Addr(0xC0FF))),
            Some(SymbolicOffset {
                base: SymbolicOffsetBase::Location(Location::external_base(Addr(0xC100))),
                offset: -1,
                radix: OffsetRadix::Decimal,
            }),
        );

        // 1. Multi-address Tier 2 struct range `$1006..=$1009` with input `"player"` skips `$1006 == base`!
        let ev_struct = core.apply_action(AppAction::ApplySymbolicOffset {
            site_address: None,
            site_location: None,
            target_address: Addr(0x1006),
            target_location: None,
            address_range: Some((Addr(0x1006), Addr(0x1009))),
            offset_range: None,
            input: "player".to_string(),
            is_global: true,
            is_zero_page_mode: false,
        });
        assert!(ev_struct.contains(&CoreEvent::StateChanged));
        assert!(
            core.state
                .labels
                .get(&Location::Offset(6))
                .is_some_and(|v| v.iter().any(|l| l.name == "player")),
            "Struct base $1006 must keep its User label"
        );
        assert_eq!(
            core.state
                .annotations
                .get(Location::Offset(6))
                .and_then(|e| e.address_offset),
            None
        );
        for off in 1u16..=3 {
            assert_eq!(
                core.state
                    .annotations
                    .get(Location::Offset(6 + usize::from(off)))
                    .and_then(|e| e.address_offset),
                Some(SymbolicOffset {
                    base: SymbolicOffsetBase::Location(Location::Offset(6)),
                    offset: off as i16,
                    radix: OffsetRadix::Decimal,
                })
            );
        }

        // 2. Secondary split-pair `operand_offset` on `$1005` is cleared when applying Tier 1 via `$1004`/`$1005`.
        core.state.annotations.update(Location::Offset(5), |e| {
            e.operand_offset = Some(SymbolicOffset {
                base: SymbolicOffsetBase::Location(Location::external_base(Addr(0xC100))),
                offset: -1,
                radix: OffsetRadix::Decimal,
            });
        });
        core.apply_action(AppAction::ApplySymbolicOffset {
            site_address: Some(Addr(0x1005)),
            site_location: None,
            target_address: Addr(0xC0FF),
            target_location: None,
            address_range: None,
            offset_range: None,
            input: "$C100 - $1".to_string(),
            is_global: false,
            is_zero_page_mode: false,
        });
        assert_eq!(
            core.state
                .annotations
                .get(Location::Offset(4))
                .and_then(|e| e.operand_offset),
            Some(SymbolicOffset {
                base: SymbolicOffsetBase::Location(Location::external_base(Addr(0xC100))),
                offset: -1,
                radix: OffsetRadix::Hex,
            })
        );
        assert_eq!(
            core.state
                .annotations
                .get(Location::Offset(5))
                .and_then(|e| e.operand_offset),
            None,
            "Secondary split-pair entry at $1005 must be cleared"
        );

        // 3. `ApplyLabel` with `"zp_ptr + 1"` while cursor is on `$1002` (`STA $FC`) clears shadowing Tier 1 at `$1002`!
        core.state.apply_operand_offsets(&[(
            Addr(0x1002),
            Some(SymbolicOffset {
                base: SymbolicOffsetBase::Location(Location::external_base(Addr(0x00FA))),
                offset: 2,
                radix: OffsetRadix::Decimal,
            }),
        )]);
        core.view.cursor_index = core
            .state
            .disassembly
            .iter()
            .position(|l| l.address == Addr(0x1002) && !l.bytes.is_empty())
            .expect("disassembly line at target address should exist");
        core.apply_action(AppAction::ApplyLabel {
            address: Addr(0x00FC),
            location: Location::external_base(Addr(0x00FC)),
            name: "zp_ptr + 1".to_string(),
            is_local: false,
        });
        assert_eq!(
            core.state
                .annotations
                .get(Location::Offset(2))
                .and_then(|e| e.operand_offset),
            None
        );
        assert_eq!(
            core.state
                .annotations
                .get(Location::external_base(Addr(0x00FC)))
                .and_then(|e| e.address_offset),
            Some(SymbolicOffset {
                base: SymbolicOffsetBase::Location(Location::external_base(Addr(0x00FB))),
                offset: 1,
                radix: OffsetRadix::Decimal,
            })
        );

        // 4. `NextImmediateFormat` on `$1000` (`LDA #<(sub_C100 - 1)`) clears stale `operand_offset` and Undo restores both!
        core.view.cursor_index = core
            .state
            .disassembly
            .iter()
            .position(|l| l.address == Addr(0x1000) && !l.bytes.is_empty())
            .expect("disassembly line at target address should exist");
        core.apply_action(AppAction::NextImmediateFormat);
        assert_eq!(
            core.state
                .annotations
                .get(Location::Offset(0))
                .and_then(|e| e.operand_offset),
            None,
            "Cycling immediate format away from LowByte must clear stale operand_offset"
        );
        core.apply_action(AppAction::Undo);
        assert_eq!(
            core.state
                .annotations
                .get(Location::Offset(0))
                .and_then(|e| e.immediate_format),
            Some(ImmediateFormat::LowByte(Addr(0xC0FF)))
        );
        assert_eq!(
            core.state
                .annotations
                .get(Location::Offset(0))
                .and_then(|e| e.operand_offset),
            Some(SymbolicOffset {
                base: SymbolicOffsetBase::Location(Location::external_base(Addr(0xC100))),
                offset: -1,
                radix: OffsetRadix::Decimal,
            })
        );
    }

    #[test]
    fn test_lo_hi_packing_clears_stale_operand_offset_and_undo_redo_restores_atomically() {
        let mut core = Core::new();
        // $1000: LDA #$FF (A9 FF)
        // $1002: LDY #$D0 (A0 D0)
        let prg = vec![0xA9, 0xFF, 0xA0, 0xD0];
        core.state
            .load_binary(Addr(0x1000), prg)
            .expect("test binary should load");
        core.state.block_types = vec![BlockType::Code; 4];
        core.state.labels.insert(
            Location::external_base(Addr(0xC100)),
            vec![Label {
                name: "sub_C100".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::Subroutine,
            }],
        );
        core.state.labels.insert(
            Location::external_base(Addr(0xD100)),
            vec![Label {
                name: "sub_D100".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::Subroutine,
            }],
        );
        core.state.perform_analysis();

        // Seed `$1000` with `LowByte($C0FF)` + `operand_offset: sub_C100 - 1` (`$C0FF`),
        // and `$1002` with `HighByte($D000)` + `operand_offset: sub_D100 - $100` (`$D000`).
        let old_sym_1000 = SymbolicOffset {
            base: SymbolicOffsetBase::Location(Location::external_base(Addr(0xC100))),
            offset: -1,
            radix: OffsetRadix::Decimal,
        };
        let old_sym_1002 = SymbolicOffset {
            base: SymbolicOffsetBase::Location(Location::external_base(Addr(0xD100))),
            offset: -256,
            radix: OffsetRadix::Hex,
        };
        core.state.apply_immediate_format_with_offset(
            Addr(0x1000),
            Some(ImmediateFormat::LowByte(Addr(0xC0FF))),
            Some(old_sym_1000),
        );
        core.state.apply_immediate_format_with_offset(
            Addr(0x1002),
            Some(ImmediateFormat::HighByte(Addr(0xD000))),
            Some(old_sym_1002),
        );

        // Place cursor on `$1000` and press `[` (`PackLoHiAddress`) -> packs target `$D0FF`!
        // Neither `$C0FF` nor `$D000` matches `$D0FF`, so BOTH stale `operand_offset` entries
        // MUST be cleared in the same undoable batch!
        core.view.cursor_index = core
            .state
            .disassembly
            .iter()
            .position(|l| l.address == Addr(0x1000) && !l.bytes.is_empty())
            .expect("disassembly line at target address should exist");
        let ev_pack = core.apply_action(AppAction::PackLoHiAddress);
        assert!(ev_pack.contains(&CoreEvent::StateChanged));

        assert_eq!(
            core.state
                .annotations
                .get(Location::Offset(0))
                .and_then(|e| e.immediate_format),
            Some(ImmediateFormat::LowByte(Addr(0xD0FF)))
        );
        assert_eq!(
            core.state
                .annotations
                .get(Location::Offset(2))
                .and_then(|e| e.immediate_format),
            Some(ImmediateFormat::HighByte(Addr(0xD0FF)))
        );
        assert_eq!(
            core.state
                .annotations
                .get(Location::Offset(0))
                .and_then(|e| e.operand_offset),
            None,
            "PackLoHiAddress must clear non-matching operand_offset on addr1"
        );
        assert_eq!(
            core.state
                .annotations
                .get(Location::Offset(2))
                .and_then(|e| e.operand_offset),
            None,
            "PackLoHiAddress must clear non-matching operand_offset on addr2"
        );

        // Single Undo MUST restore BOTH previous `immediate_format` AND `operand_offset` on `$1000` and `$1002`!
        core.apply_action(AppAction::Undo);
        assert_eq!(
            core.state
                .annotations
                .get(Location::Offset(0))
                .and_then(|e| e.immediate_format),
            Some(ImmediateFormat::LowByte(Addr(0xC0FF)))
        );
        assert_eq!(
            core.state
                .annotations
                .get(Location::Offset(0))
                .and_then(|e| e.operand_offset),
            Some(old_sym_1000)
        );
        assert_eq!(
            core.state
                .annotations
                .get(Location::Offset(2))
                .and_then(|e| e.immediate_format),
            Some(ImmediateFormat::HighByte(Addr(0xD000)))
        );
        assert_eq!(
            core.state
                .annotations
                .get(Location::Offset(2))
                .and_then(|e| e.operand_offset),
            Some(old_sym_1002)
        );

        // Redo MUST re-apply packed `$D0FF` formats and re-clear both stale `operand_offset` entries!
        core.apply_action(AppAction::Redo);
        assert_eq!(
            core.state
                .annotations
                .get(Location::Offset(0))
                .and_then(|e| e.immediate_format),
            Some(ImmediateFormat::LowByte(Addr(0xD0FF)))
        );
        assert_eq!(
            core.state
                .annotations
                .get(Location::Offset(0))
                .and_then(|e| e.operand_offset),
            None
        );
        assert_eq!(
            core.state
                .annotations
                .get(Location::Offset(2))
                .and_then(|e| e.operand_offset),
            None
        );
    }

    #[test]
    fn test_tier2_zp_rejects_non_zp_base_while_tier1_forced_absolute_allows_it() {
        let mut core = Core::new();
        core.state.set_origin(Addr(0x1000));
        core.state.settings.all_labels = true;
        // $1000: LDA $FF (A5 FF), $1002: LDA $00FF,X (BD FF 00), $1005: RTS (60)
        core.state.raw_data = vec![0xA5, 0xFF, 0xBD, 0xFF, 0x00, 0x60];
        core.state.block_types = vec![BlockType::Code; 6];
        core.state.labels.insert(
            Location::external_base(Addr(0x0100)),
            vec![Label {
                name: "table_0100".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::Field,
            }],
        );
        let _ = core.state.perform_analysis();

        // 1. Pressing `-` on external equate `zpa_FF = $ff` rejects `base = $0100 > $00FF`.
        core.view.cursor_index = core
            .state
            .disassembly
            .iter()
            .position(|l| l.external_label_address == Some(Addr(0x00FF)))
            .expect("disassembly line referencing $00FF should exist");
        let ev_nudge = core.apply_action(AppAction::NudgeSymbolicOffset { delta: -1 });
        assert!(ev_nudge.iter().any(|ev| matches!(
            ev,
            CoreEvent::StatusMessage(m) if m.contains("<= $00FF")
        )));
        assert!(
            core.state
                .annotations
                .get(Location::external_base(Addr(0x00FF)))
                .and_then(|e| e.address_offset)
                .is_none()
        );

        // 2. `validate_user_label_or_address_offset` (`l`) rejects `"$0100 - 1"` on `$00FF`.
        assert!(
            core.state
                .validate_user_label_or_address_offset(
                    Addr(0x00FF),
                    "$0100 - 1",
                    LabelLocality::Global,
                    None,
                )
                .is_err()
        );

        // 3. `validate_symbolic_offset_submission` on 3-byte `BD FF 00` rejects `is_global: true`,
        //    and accepts `is_global: false` (Tier 1 `operand_offset`).
        let global_req = SymbolicOffsetSubmission {
            site_address: Some(Addr(0x1002)),
            site_location: None,
            target_address: Addr(0x00FF),
            target_location: None,
            address_range: None,
            offset_range: None,
            input: "table_0100 - 1",
            is_global: true,
            is_zero_page_mode: false,
        };
        assert!(validate_symbolic_offset_submission(&core.state, &global_req).is_err());

        let tier1_req = SymbolicOffsetSubmission {
            is_global: false,
            ..global_req
        };
        assert!(validate_symbolic_offset_submission(&core.state, &tier1_req).is_ok());

        // 4. Suggestion and `+` nudge ignore legacy `base = $0100` Tier 1 on 2-byte `LDA $FF` (`$1000`).
        let legacy_non_zp = SymbolicOffset {
            base: SymbolicOffsetBase::Location(Location::external_base(Addr(0x0100))),
            offset: -1,
            radix: OffsetRadix::Decimal,
        };
        core.state.annotations.update(Location::Offset(0), |e| {
            e.operand_offset = Some(legacy_non_zp);
        });
        assert_eq!(
            core.state.suggest_symbolic_offset(
                Some(Addr(0x1000)),
                Addr(0x00FF),
                OffsetAddressing::ZeroPage,
            ),
            SymbolicOffsetSuggestion {
                expression: String::new(),
                default_is_global: true,
            }
        );
        core.view.cursor_index = core
            .state
            .disassembly
            .iter()
            .position(|l| l.address == Addr(0x1000) && !l.bytes.is_empty())
            .expect("disassembly line at target address should exist");
        core.apply_action(AppAction::NudgeSymbolicOffset { delta: 1 });
        assert_eq!(
            core.state
                .annotations
                .get(Location::Offset(0))
                .and_then(|e| e.operand_offset)
                .map(|s| (s.base, s.offset)),
            Some((
                SymbolicOffsetBase::Location(Location::external_base(Addr(0x00FE))),
                1
            ))
        );
    }

    #[test]
    fn test_nudge_operand_with_active_tier2_address_offset_and_single_step_undo() {
        let mut core = Core::new();
        core.state.set_origin(Addr(0x1000));
        // $1000: LDA ($FB),Y (B1 FB), $1002: STA $FC (85 FC), $1004: LDA $FC (A5 FC), $1006: RTS (60)
        core.state.raw_data = vec![0xB1, 0xFB, 0x85, 0xFC, 0xA5, 0xFC, 0x60];
        core.state.block_types = vec![BlockType::Code; 7];
        core.state.labels.insert(
            Location::external_base(Addr(0x00FB)),
            vec![Label {
                name: "zp_ptr".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::ZeroPagePointer,
            }],
        );
        let _ = core.state.perform_analysis();

        // Apply default `o` -> `Enter` (`zp_ptr + 1`, Tier 2) on `STA $FC`.
        let suggestion = core.state.suggest_symbolic_offset(
            Some(Addr(0x1002)),
            Addr(0x00FC),
            OffsetAddressing::ZeroPage,
        );
        assert_eq!(
            (suggestion.expression.as_str(), suggestion.default_is_global),
            ("zp_ptr + 1", true)
        );
        core.apply_action(AppAction::ApplySymbolicOffset {
            site_address: Some(Addr(0x1002)),
            site_location: None,
            target_address: Addr(0x00FC),
            target_location: None,
            address_range: None,
            offset_range: None,
            input: suggestion.expression,
            is_global: true,
            is_zero_page_mode: true,
        });

        // Position cursor on `sta zp_ptr + 1` and press `+`.
        core.view.cursor_index = core
            .state
            .disassembly
            .iter()
            .position(|l| l.address == Addr(0x1002) && !l.bytes.is_empty())
            .expect("disassembly line at target address should exist");
        core.apply_action(AppAction::NudgeSymbolicOffset { delta: 1 });

        assert_eq!(
            core.state
                .annotations
                .get(Location::external_base(Addr(0x00FC)))
                .and_then(|e| e.address_offset)
                .map(|s| (s.base, s.offset)),
            Some((
                SymbolicOffsetBase::Location(Location::external_base(Addr(0x00FA))),
                2
            ))
        );
        assert!(
            core.state
                .annotations
                .get(Location::Offset(2))
                .and_then(|e| e.operand_offset)
                .is_none()
        );

        // Press `-` twice. The first press restores `+ 1` and the second press shows `sta zpa_FC`.
        core.view.cursor_index = core
            .state
            .disassembly
            .iter()
            .position(|l| l.address == Addr(0x1002) && !l.bytes.is_empty())
            .expect("disassembly line at target address should exist");
        core.apply_action(AppAction::NudgeSymbolicOffset { delta: -1 });
        assert_eq!(
            core.state
                .annotations
                .get(Location::external_base(Addr(0x00FC)))
                .and_then(|e| e.address_offset)
                .map(|s| (s.base, s.offset)),
            Some((
                SymbolicOffsetBase::Location(Location::external_base(Addr(0x00FB))),
                1
            ))
        );

        core.view.cursor_index = core
            .state
            .disassembly
            .iter()
            .position(|l| l.address == Addr(0x1002) && !l.bytes.is_empty())
            .expect("disassembly line at target address should exist");
        core.apply_action(AppAction::NudgeSymbolicOffset { delta: -1 });
        assert!(
            core.state
                .annotations
                .get(Location::external_base(Addr(0x00FC)))
                .and_then(|e| e.address_offset)
                .is_none()
        );
        let cleared_line = core
            .state
            .disassembly
            .iter()
            .find(|l| l.address == Addr(0x1002) && !l.bytes.is_empty())
            .expect("disassembly line at target address should exist");
        assert_eq!(cleared_line.operand, "zpa_FC");

        // Single-step `Undo` restores `+ 1`, then `+ 2`, then `+ 1`.
        core.apply_action(AppAction::Undo);
        assert_eq!(
            core.state
                .annotations
                .get(Location::external_base(Addr(0x00FC)))
                .and_then(|e| e.address_offset)
                .map(|s| (s.base, s.offset)),
            Some((
                SymbolicOffsetBase::Location(Location::external_base(Addr(0x00FB))),
                1
            ))
        );
        core.apply_action(AppAction::Undo);
        assert_eq!(
            core.state
                .annotations
                .get(Location::external_base(Addr(0x00FC)))
                .and_then(|e| e.address_offset)
                .map(|s| (s.base, s.offset)),
            Some((
                SymbolicOffsetBase::Location(Location::external_base(Addr(0x00FA))),
                2
            ))
        );
        core.apply_action(AppAction::Undo);
        assert_eq!(
            core.state
                .annotations
                .get(Location::external_base(Addr(0x00FC)))
                .and_then(|e| e.address_offset)
                .map(|s| (s.base, s.offset)),
            Some((
                SymbolicOffsetBase::Location(Location::external_base(Addr(0x00FB))),
                1
            ))
        );

        // Selecting both `STA $FC` and `LDA $FC` deduplicates Tier 2 nudging on `$00FC` once.
        let idx_1002 = core
            .state
            .disassembly
            .iter()
            .position(|l| l.address == Addr(0x1002) && !l.bytes.is_empty())
            .expect("disassembly line at target address should exist");
        let idx_1004 = core
            .state
            .disassembly
            .iter()
            .position(|l| l.address == Addr(0x1004) && !l.bytes.is_empty())
            .expect("disassembly line at target address should exist");
        core.view.selection_start = Some(idx_1002);
        core.view.cursor_index = idx_1004;
        core.view.is_visual_mode = true;
        core.apply_action(AppAction::NudgeSymbolicOffset { delta: 1 });
        assert_eq!(
            core.state
                .annotations
                .get(Location::external_base(Addr(0x00FC)))
                .and_then(|e| e.address_offset)
                .map(|s| (s.base, s.offset)),
            Some((
                SymbolicOffsetBase::Location(Location::external_base(Addr(0x00FA))),
                2
            ))
        );
    }

    #[test]
    fn test_symbolic_offset_uncollapsed_multi_entry_lines_and_grouped_selected_byte_structs() {
        let mut core = Core::new();
        // Verify default `DocumentSettings` (`addresses_per_line == 5`, `bytes_per_line == 8`).
        assert_eq!(core.state.settings.addresses_per_line, 5);
        assert_eq!(core.state.settings.bytes_per_line, 8);

        core.state.set_origin(Addr(0x1000));
        // $1000..=$1005: 3-entry uncollapsed `.word` table ($101F, $101F, $101F)
        // $1006..=$100B: 3-entry uncollapsed `LoHiAddress` table ($101F, $101F, $101F)
        // $100C..=$100F: 4-byte grouped `player: .byte` struct
        // $1010..=$1019: 10-byte multi-line `enemy: .byte` struct (2 lines under `bytes_per_line = 8`)
        // $101A..=$101F: padding + `$1020: RTS` (`sub_1020`)
        let mut raw = vec![
            0x1F, 0x10, 0x1F, 0x10, 0x1F, 0x10, // $1000..=$1005
            0x1F, 0x1F, 0x1F, 0x10, 0x10, 0x10, // $1006..=$100B
            0x01, 0x02, 0x03, 0x04, // $100C..=$100F
        ];
        raw.extend([0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19]); // $1010..=$1019
        raw.extend(vec![0xEA; 6]); // $101A..=$101F
        raw.push(0x60); // $1020
        core.state.raw_data = raw;

        let mut btypes = vec![BlockType::Address; 6];
        btypes.extend(vec![BlockType::LoHiAddress; 6]);
        btypes.extend(vec![BlockType::DataByte; 14]);
        btypes.extend(vec![BlockType::Code; 7]);
        core.state.block_types = btypes;
        core.state.splitters.insert(Location::Offset(0x10));

        core.state.insert_user_labels(&[
            (0x100C, "player"),
            (0x1010, "enemy"),
            (0x1020, "sub_1020"),
        ]);
        let _ = core.state.perform_analysis();

        // 1. 3-entry uncollapsed `.word` line opens range `Some(($1000, $1005))` with `"-1"`.
        core.view.cursor_index = core
            .state
            .disassembly
            .iter()
            .position(|l| l.address == Addr(0x1000) && !l.bytes.is_empty())
            .expect("disassembly line at target address should exist");
        let ev_word = core.apply_action(AppAction::SymbolicOffsetDialog);
        assert!(ev_word.iter().any(|ev| matches!(
            ev,
            CoreEvent::DialogRequested(DialogType::SymbolicOffset {
                address_range: Some((Addr(0x1000), Addr(0x1005))),
                initial_input,
                is_global: false,
                ..
            }) if initial_input == "-1"
        )));

        // 2. 3-entry uncollapsed `LoHiAddress` first-half line (`$1006..=$1008`) maps all 3 pairs.
        core.view.cursor_index = core
            .state
            .disassembly
            .iter()
            .position(|l| l.address == Addr(0x1006) && !l.bytes.is_empty())
            .expect("disassembly line at target address should exist");
        let ev_lohi = core.apply_action(AppAction::SymbolicOffsetDialog);
        assert!(ev_lohi.iter().any(|ev| matches!(
            ev,
            CoreEvent::DialogRequested(DialogType::SymbolicOffset {
                address_range: Some((Addr(0x1006), Addr(0x1008))),
                initial_input,
                is_global: false,
                ..
            }) if initial_input == "-1"
        )));

        // 3. Grouped 4-byte `player: .byte` line opens `Some(($100C, $100F))` prefilled with `"player"`.
        core.view.cursor_index = core
            .state
            .disassembly
            .iter()
            .position(|l| l.address == Addr(0x100C) && !l.bytes.is_empty())
            .expect("disassembly line at target address should exist");
        let ev_struct = core.apply_action(AppAction::SymbolicOffsetDialog);
        assert!(ev_struct.iter().any(|ev| matches!(
            ev,
            CoreEvent::DialogRequested(DialogType::SymbolicOffset {
                address_range: Some((Addr(0x100C), Addr(0x100F))),
                initial_input,
                is_global: true,
                lock_global: true,
                ..
            }) if initial_input == "player"
        )));

        core.apply_action(AppAction::ApplySymbolicOffset {
            site_address: None,
            site_location: None,
            target_address: Addr(0x100C),
            target_location: None,
            address_range: Some((Addr(0x100C), Addr(0x100F))),
            offset_range: None,
            input: "player".to_string(),
            is_global: true,
            is_zero_page_mode: false,
        });
        assert_eq!(
            core.state
                .annotations
                .get(Location::Offset(0x0D))
                .and_then(|e| e.address_offset)
                .map(|s| (s.base, s.offset)),
            Some((SymbolicOffsetBase::Location(Location::Offset(0x0C)), 1))
        );

        // Pressing `+` and `-` on grouped `player: .byte` nudges `$100D..=$100F` and keeps `player`.
        core.view.cursor_index = core
            .state
            .disassembly
            .iter()
            .position(|l| l.address == Addr(0x100C) && !l.bytes.is_empty())
            .expect("disassembly line at target address should exist");
        core.apply_action(AppAction::NudgeSymbolicOffset { delta: 1 });
        assert_eq!(
            core.state
                .annotations
                .get(Location::Offset(0x0D))
                .and_then(|e| e.address_offset)
                .map(|s| (s.base, s.offset)),
            Some((SymbolicOffsetBase::Location(Location::Offset(0x0B)), 2))
        );
        assert_eq!(
            core.state
                .labels
                .get(&Location::Offset(0x0C))
                .expect("player label should exist at $100C")[0]
                .name,
            "player"
        );
        core.apply_action(AppAction::NudgeSymbolicOffset { delta: -1 });
        assert_eq!(
            core.state
                .annotations
                .get(Location::Offset(0x0D))
                .and_then(|e| e.address_offset)
                .map(|s| (s.base, s.offset)),
            Some((SymbolicOffsetBase::Location(Location::Offset(0x0C)), 1))
        );

        // 4. Visual Mode selection of multi-line `enemy: .byte` struct (`$1010..=$1019`) + `+`/`-`.
        core.apply_action(AppAction::ApplySymbolicOffset {
            site_address: None,
            site_location: None,
            target_address: Addr(0x1010),
            target_location: None,
            address_range: Some((Addr(0x1010), Addr(0x1019))),
            offset_range: None,
            input: "enemy".to_string(),
            is_global: true,
            is_zero_page_mode: false,
        });
        let idx_1010 = core
            .state
            .disassembly
            .iter()
            .position(|l| l.address == Addr(0x1010) && !l.bytes.is_empty())
            .expect("disassembly line at target address should exist");
        let idx_1018 = core
            .state
            .disassembly
            .iter()
            .position(|l| l.address == Addr(0x1018) && !l.bytes.is_empty())
            .expect("disassembly line at target address should exist");
        core.view.selection_start = Some(idx_1010);
        core.view.cursor_index = idx_1018;
        core.view.is_visual_mode = true;
        core.apply_action(AppAction::NudgeSymbolicOffset { delta: 1 });
        assert_eq!(
            core.state
                .annotations
                .get(Location::Offset(0x19))
                .and_then(|e| e.address_offset)
                .map(|s| s.offset),
            Some(10)
        );
    }

    fn build_two_equate_preamble_core() -> crate::Core {
        let mut core = Core::new();
        core.state.set_origin(Addr(0x1000));
        core.state.settings.all_labels = true;
        // $1000: JSR $1007 (20 07 10), $1003: STA $FC (85 FC), $1005: STA $FD (85 FD), $1007: RTS (60)
        core.state.raw_data = vec![0x20, 0x07, 0x10, 0x85, 0xFC, 0x85, 0xFD, 0x60];
        core.state.block_types = vec![BlockType::Code; 8];
        let _ = core.state.perform_analysis();
        core
    }

    #[test]
    fn test_preamble_equate_suppression_reanchors_to_preceding_equate_or_body() {
        let mut core = build_two_equate_preamble_core();

        core.view.cursor_index = core
            .state
            .disassembly
            .iter()
            .position(|l| l.external_label_address == Some(Addr(0x00FD)))
            .expect("disassembly line referencing $00FD should exist");
        core.apply_action(AppAction::NudgeSymbolicOffset { delta: 1 });
        assert_eq!(
            core.state.disassembly[core.view.cursor_index].external_label_address,
            Some(Addr(0x00FC))
        );
        core.apply_action(AppAction::Undo);

        core.view.cursor_index = core
            .state
            .disassembly
            .iter()
            .position(|l| l.external_label_address == Some(Addr(0x00FD)))
            .expect("disassembly line referencing $00FD should exist");
        core.apply_action(AppAction::ApplySymbolicOffset {
            site_address: None,
            site_location: None,
            target_address: Addr(0x00FD),
            target_location: None,
            address_range: None,
            offset_range: None,
            input: "+1".to_string(),
            is_global: true,
            is_zero_page_mode: true,
        });
        assert_eq!(
            core.state.disassembly[core.view.cursor_index].external_label_address,
            Some(Addr(0x00FC))
        );
        core.apply_action(AppAction::Undo);

        core.view.cursor_index = core
            .state
            .disassembly
            .iter()
            .position(|l| l.external_label_address == Some(Addr(0x00FD)))
            .expect("disassembly line referencing $00FD should exist");
        core.apply_action(AppAction::ApplyLabel {
            address: Addr(0x00FD),
            location: Location::external_base(Addr(0x00FD)),
            name: "$fc + 1".to_string(),
            is_local: false,
        });
        assert_eq!(
            core.state.disassembly[core.view.cursor_index].external_label_address,
            Some(Addr(0x00FC))
        );

        // Suppressing the sole remaining preamble equate (`$00FC`) when `$00FB` is excluded
        // empties the preamble and falls back to the first navigable body row (`$1000`).
        core.state.excluded_addresses.insert(Addr(0x00FB));
        core.apply_action(AppAction::NudgeSymbolicOffset { delta: 1 });
        assert!(
            core.state
                .disassembly
                .iter()
                .all(|l| l.external_label_address.is_none())
        );
        let current = &core.state.disassembly[core.view.cursor_index];
        assert!(current.is_navigable());
        assert_eq!(current.address, Addr(0x1000));
        assert!(!current.bytes.is_empty());
    }

    #[test]
    fn test_visual_mode_preamble_equate_selection_clears_and_reports_full_range() {
        let mut core = build_two_equate_preamble_core();

        let fc_idx = core
            .state
            .disassembly
            .iter()
            .position(|l| l.external_label_address == Some(Addr(0x00FC)))
            .expect("disassembly line referencing $00FC should exist");
        let fd_idx = core
            .state
            .disassembly
            .iter()
            .position(|l| l.external_label_address == Some(Addr(0x00FD)))
            .expect("disassembly line referencing $00FD should exist");
        core.view.selection_start = Some(fc_idx);
        core.view.cursor_index = fd_idx;
        core.view.is_visual_mode = true;

        let open_events = core.apply_action(AppAction::SymbolicOffsetDialog);
        assert!(open_events.contains(&CoreEvent::StatusMessage(
            "Set Symbolic Offset for $00FC..=$00FD".to_string()
        )));

        core.apply_action(AppAction::NudgeSymbolicOffset { delta: 1 });
        assert!(!core.view.is_visual_mode);
        assert!(core.view.selection_start.is_none());

        // Second nudge operates only on the remaining equate/cursor without touching body `$1000: JSR`.
        core.apply_action(AppAction::NudgeSymbolicOffset { delta: 1 });
        assert!(
            core.state
                .annotations
                .get(Location::Offset(0))
                .and_then(|e| e.operand_offset)
                .is_none()
        );
        let jsr_line = core
            .state
            .disassembly
            .iter()
            .find(|l| l.address == Addr(0x1000) && !l.bytes.is_empty())
            .expect("disassembly line at target address should exist");
        assert_eq!(jsr_line.operand, "r_1007");
    }

    #[test]
    fn test_sub_cursor_and_scroll_coordinates_clamp_when_lines_or_labels_shrink() {
        let mut core = build_two_equate_preamble_core();

        core.apply_action(AppAction::ApplyLabel {
            address: Addr(0x1000),
            location: Location::Offset(0),
            name: "very_long_subroutine_entry_name".to_string(),
            is_local: false,
        });
        let body_idx = core
            .state
            .disassembly
            .iter()
            .position(|l| l.address == Addr(0x1000) && !l.bytes.is_empty())
            .expect("disassembly line at target address should exist");
        core.view.cursor_index = body_idx;
        core.view.sub_cursor_index = 1;
        core.view.scroll_index = core.state.disassembly.len() + 10;
        core.view.scroll_sub_index = 99;

        core.apply_action(AppAction::ApplyLabel {
            address: Addr(0x1000),
            location: Location::Offset(0),
            name: "main".to_string(),
            is_local: false,
        });
        assert_eq!(core.view.sub_cursor_index, 0);
        assert_eq!(core.view.scroll_index, core.state.disassembly.len() - 1);
        assert_eq!(core.view.scroll_sub_index, 0);
    }

    #[test]
    fn test_nudge_symbolic_offset_targets_mid_instruction_sub_cursor_row() {
        let mut core = Core::new();
        core.state.set_origin(Addr(0x1000));
        // $1000: LDA $1234 (AD 34 12), $1003: STA $1001 (8D 01 10 -> SMC writes $1001), $1006: RTS (60)
        core.state.raw_data = vec![0xAD, 0x34, 0x12, 0x8D, 0x01, 0x10, 0x60];
        core.state.block_types = vec![BlockType::Code; 7];
        core.state
            .insert_typed_user_labels(&[(0x1000, "smc_load", LabelType::Subroutine)]);
        let _ = core.state.perform_analysis();

        let lda_idx = core
            .state
            .disassembly
            .iter()
            .position(|l| l.address == Addr(0x1000) && !l.bytes.is_empty())
            .expect("disassembly line at target address should exist");
        // Sub-row 0 is `smc_load = * + 1` (`f_1001 = * + 1` at `$1001`); find the sub-index for `$1001`.
        let line = &core.state.disassembly[lda_idx];
        let sub_idx = (0..10)
            .find(|&idx| line.address_at_sub_index(&core.state, idx) == Addr(0x1001))
            .expect("mid-instruction sub-row for $1001");

        core.view.cursor_index = lda_idx;
        core.view.sub_cursor_index = sub_idx;
        core.apply_action(AppAction::NudgeSymbolicOffset { delta: 1 });

        // `$1001`'s Tier 2 `address_offset` becomes `smc_load + 1`, while `$1000`'s operand (`$1234`) stays untouched.
        assert_eq!(
            core.state
                .annotations
                .get(Location::Offset(1))
                .and_then(|e| e.address_offset),
            Some(SymbolicOffset {
                base: SymbolicOffsetBase::Location(Location::Offset(0)),
                offset: 1,
                radix: OffsetRadix::Decimal,
            })
        );
        assert!(
            core.state
                .annotations
                .get(Location::Offset(0))
                .and_then(|e| e.operand_offset)
                .is_none()
        );
        let sta_line = core
            .state
            .disassembly
            .iter()
            .find(|l| l.address == Addr(0x1003) && !l.bytes.is_empty())
            .expect("disassembly line at target address should exist");
        assert_eq!(sta_line.operand, "smc_load + 1");
    }

    #[test]
    fn test_multi_line_tier2_promotion_clears_all_shadowing_tier1_offsets_and_undoes() {
        let mut core = Core::new();
        core.state.set_origin(Addr(0x1000));
        // $1000: LDA $FC (A5 FC), $1002: STA $FD (85 FD), $1004: RTS (60)
        core.state.raw_data = vec![0xA5, 0xFC, 0x85, 0xFD, 0x60];
        core.state.block_types = vec![BlockType::Code; 5];
        core.state
            .insert_typed_user_labels(&[(0x00FB, "zp_ptr", LabelType::ZeroPagePointer)]);
        let _ = core.state.perform_analysis();

        // Seed shadowing Tier 1 `operand_offset` entries on BOTH `$1000` and `$1002`.
        let t1_1000 = SymbolicOffset {
            base: SymbolicOffsetBase::Location(Location::external_base(Addr(0x00FA))),
            offset: 2,
            radix: OffsetRadix::Decimal,
        };
        let t1_1002 = SymbolicOffset {
            base: SymbolicOffsetBase::Location(Location::external_base(Addr(0x00FA))),
            offset: 3,
            radix: OffsetRadix::Decimal,
        };
        core.state
            .apply_operand_offsets(&[(Addr(0x1000), Some(t1_1000)), (Addr(0x1002), Some(t1_1002))]);

        // Promote selection `$1000..=$1002` to global Tier 2 (`is_global: true`, `"zp_ptr"`).
        core.apply_action(AppAction::ApplySymbolicOffset {
            site_address: Some(Addr(0x1000)),
            site_location: None,
            target_address: Addr(0x00FC),
            target_location: None,
            address_range: Some((Addr(0x1000), Addr(0x1003))),
            offset_range: None,
            input: "zp_ptr".to_string(),
            is_global: true,
            is_zero_page_mode: true,
        });

        assert!(
            core.state
                .annotations
                .get(Location::Offset(0))
                .and_then(|e| e.operand_offset)
                .is_none()
        );
        assert!(
            core.state
                .annotations
                .get(Location::Offset(2))
                .and_then(|e| e.operand_offset)
                .is_none()
        );
        assert_eq!(
            core.state
                .annotations
                .get(Location::external_base(Addr(0x00FC)))
                .and_then(|e| e.address_offset)
                .map(|s| (s.base, s.offset)),
            Some((
                SymbolicOffsetBase::Location(Location::external_base(Addr(0x00FB))),
                1
            ))
        );
        assert_eq!(
            core.state
                .annotations
                .get(Location::external_base(Addr(0x00FD)))
                .and_then(|e| e.address_offset)
                .map(|s| (s.base, s.offset)),
            Some((
                SymbolicOffsetBase::Location(Location::external_base(Addr(0x00FB))),
                2
            ))
        );

        // Single Undo restores BOTH Tier 1 offsets and clears BOTH Tier 2 offsets.
        core.apply_action(AppAction::Undo);
        assert_eq!(
            core.state
                .annotations
                .get(Location::Offset(0))
                .and_then(|e| e.operand_offset),
            Some(t1_1000)
        );
        assert_eq!(
            core.state
                .annotations
                .get(Location::Offset(2))
                .and_then(|e| e.operand_offset),
            Some(t1_1002)
        );
        assert!(
            core.state
                .annotations
                .get(Location::external_base(Addr(0x00FC)))
                .and_then(|e| e.address_offset)
                .is_none()
        );
        assert!(
            core.state
                .annotations
                .get(Location::external_base(Addr(0x00FD)))
                .and_then(|e| e.address_offset)
                .is_none()
        );
    }

    #[test]
    fn test_symbolic_offset_dialog_on_collapsed_blocks_and_mid_instruction_sub_cursor() {
        let mut core = Core::new();
        core.state.set_origin(Addr(0x1000));
        // $1000..=$1002: LDA $1234 (AD 34 12) with two mid-instruction labels ($1001, $1002)
        // $1003..=$1008: 3-pair LoHiAddress table ($100F, $100F, $100F)
        // $1009..=$100C: 4-byte DataByte struct (`player` at $1009)
        // $100D..=$100F: NOP padding, $1010: RTS (`sub_1010`)
        core.state.raw_data = vec![
            0xAD, 0x34, 0x12, // $1000..=$1002
            0x0F, 0x0F, 0x0F, 0x10, 0x10, 0x10, // $1003..=$1008
            0xAA, 0xBB, 0xCC, 0xDD, // $1009..=$100C
            0xEA, 0xEA, 0xEA, // $100D..=$100F
            0x60, // $1010
        ];
        let mut btypes = vec![BlockType::Code; 3];
        btypes.extend(vec![BlockType::LoHiAddress; 6]);
        btypes.extend(vec![BlockType::DataByte; 4]);
        btypes.extend(vec![BlockType::Code; 4]);
        core.state.block_types = btypes;
        core.state.insert_user_labels(&[
            (0x1000, "self_mod"),
            (0x1001, "mid_lo"),
            (0x1002, "mid_hi"),
            (0x1009, "player"),
            (0x1010, "sub_1010"),
        ]);
        core.state.collapsed_blocks = vec![(0x03, 0x08), (0x09, 0x0C)];
        core.state.disassemble();

        // 1. Collapsed `LoHiAddress` block (`line.is_collapsed == true`) opens multi-entry operand dialog.
        let idx_collapsed_lohi = core
            .state
            .disassembly
            .iter()
            .position(|l| l.address == Addr(0x1003) && l.is_collapsed)
            .expect("collapsed LoHiAddress row");
        core.view.cursor_index = idx_collapsed_lohi;
        core.view.sub_cursor_index = 0;
        let ev_collapsed_lohi = core.apply_action(AppAction::SymbolicOffsetDialog);
        assert!(ev_collapsed_lohi.iter().any(|ev| matches!(
            ev,
            CoreEvent::DialogRequested(DialogType::SymbolicOffset {
                site_address: Some(Addr(0x1003)),
                target_address: Addr(0x100F),
                address_range: Some((Addr(0x1003), Addr(0x1008))),
                initial_input,
                is_global: false,
                lock_global: false,
                is_zero_page_mode: false,
                ..
            }) if initial_input == "-1"
        )));

        // 2. Collapsed `DataByte` struct block (`line.is_collapsed == true`) opens global struct range dialog.
        let idx_collapsed_struct = core
            .state
            .disassembly
            .iter()
            .position(|l| l.address == Addr(0x1009) && l.is_collapsed)
            .expect("collapsed DataByte struct row");
        core.view.cursor_index = idx_collapsed_struct;
        let ev_collapsed_struct = core.apply_action(AppAction::SymbolicOffsetDialog);
        assert!(ev_collapsed_struct.iter().any(|ev| matches!(
            ev,
            CoreEvent::DialogRequested(DialogType::SymbolicOffset {
                site_address: None,
                target_address: Addr(0x1009),
                address_range: Some((Addr(0x1009), Addr(0x100C))),
                initial_input,
                is_global: true,
                lock_global: true,
                is_zero_page_mode: false,
                ..
            }) if initial_input == "player"
        )));

        // 3. Mid-instruction label sub-cursor (`sub_cursor_index = 1 > 0`, `sub_addr == $1002 != line.address`)
        //    opens a single-address global Tier 2 dialog for `$1002`, whereas the opcode sub-row (`2`) edits `$1234`.
        let idx_1000 = core
            .state
            .disassembly
            .iter()
            .position(|l| l.address == Addr(0x1000) && !l.bytes.is_empty())
            .expect("$1000 instruction row");
        assert_eq!(
            core.state.disassembly[idx_1000].address_at_sub_index(&core.state, 1),
            Addr(0x1002)
        );
        core.view.cursor_index = idx_1000;
        core.view.sub_cursor_index = 1;
        let ev_mid_sub = core.apply_action(AppAction::SymbolicOffsetDialog);
        assert!(ev_mid_sub.iter().any(|ev| matches!(
            ev,
            CoreEvent::DialogRequested(DialogType::SymbolicOffset {
                site_address: None,
                target_address: Addr(0x1002),
                address_range: None,
                initial_input,
                is_global: true,
                lock_global: true,
                is_zero_page_mode: false,
                ..
            }) if initial_input == "mid_lo + 1"
        )));

        core.view.sub_cursor_index = 2;
        let ev_opcode_sub = core.apply_action(AppAction::SymbolicOffsetDialog);
        assert!(ev_opcode_sub.iter().any(|ev| matches!(
            ev,
            CoreEvent::DialogRequested(DialogType::SymbolicOffset {
                site_address: Some(Addr(0x1000)),
                target_address: Addr(0x1234),
                address_range: None,
                lock_global: false,
                ..
            })
        )));
    }

    #[test]
    fn test_apply_block_type_companion_panes_and_odd_byte_error() {
        use crate::view_state::RightPane;

        let mut core = Core::new();
        core.state.set_origin(Addr(0x2000));
        core.state.raw_data = vec![0xEA; 0x4200];
        core.state.block_types = vec![BlockType::Undefined; 0x4200];
        core.state.disassemble();

        // 1. Sprites backward selection (2 -> 1 => offsets 64..192) -> Byte, then Undo.
        core.view.active_pane = ActivePane::Sprites;
        core.view.sprites_cursor_index = 1;
        core.view.sprites_selection_start = Some(2);
        core.view.is_visual_mode = true;
        core.view.selection_start = Some(0);
        let sprites_events = core.apply_action(AppAction::Byte);
        assert!(sprites_events.contains(&CoreEvent::StateChanged));
        assert!(sprites_events.contains(&CoreEvent::ViewChanged));
        assert!(
            core.state.block_types[64..192]
                .iter()
                .all(|&block_type| block_type == BlockType::DataByte)
        );
        assert!(
            core.state.block_types[0..64]
                .iter()
                .all(|&block_type| block_type == BlockType::Undefined)
        );
        assert_eq!(core.view.sprites_selection_start, None);
        assert!(!core.view.is_visual_mode);
        assert_eq!(core.view.selection_start, None);

        core.apply_action(AppAction::Undo);
        assert!(
            core.state.block_types[64..192]
                .iter()
                .all(|&block_type| block_type == BlockType::Undefined)
        );

        // 2. Charset passive focus (index 1 => offsets 8..16) -> Code.
        core.view.active_pane = ActivePane::Charset;
        core.view.charset_cursor_index = 1;
        core.view.charset_selection_start = None;
        let charset_events = core.apply_action(AppAction::Code);
        assert!(charset_events.contains(&CoreEvent::StateChanged));
        assert!(
            core.state.block_types[8..16]
                .iter()
                .all(|&block_type| block_type == BlockType::Code)
        );

        // 3. Bitmap multi-item selection (0 -> 1 => offsets 0..0x3F40) -> Word.
        core.view.active_pane = ActivePane::Bitmap;
        core.view.bitmap_cursor_index = 1;
        core.view.bitmap_selection_start = Some(0);
        let bitmap_events = core.apply_action(AppAction::Word);
        assert!(bitmap_events.contains(&CoreEvent::StateChanged));
        assert!(
            core.state.block_types[0..0x3F40]
                .iter()
                .all(|&block_type| block_type == BlockType::DataWord)
        );
        assert!(
            core.state.block_types[0x3F40..0x4200]
                .iter()
                .all(|&block_type| block_type == BlockType::Undefined)
        );
        assert_eq!(core.view.bitmap_selection_start, None);

        // 4. HexDump range selection (offsets 0..4, even length) -> LoHiAddress.
        core.view.active_pane = ActivePane::HexDump;
        core.view.right_pane = RightPane::HexDump16;
        core.view.hex_cursor_index = 0;
        core.view.hex_col_cursor = 3;
        core.view.hex_selection_start = Some(0);
        core.view.hex_selection_start_col = 0;
        let hex_events = core.apply_action(AppAction::SetLoHiAddress);
        assert!(hex_events.contains(&CoreEvent::StateChanged));
        assert!(
            core.state.block_types[0..4]
                .iter()
                .all(|&block_type| block_type == BlockType::LoHiAddress)
        );
        assert_eq!(core.view.hex_selection_start, None);
        assert_eq!(core.view.hex_selection_start_col, 0);

        // 5. Odd-byte validation failure on unaligned origin ($0801, sprite 0 = 63 bytes)
        //    must preserve all active selection anchors.
        let mut odd_core = Core::new();
        odd_core.state.set_origin(Addr(0x0801));
        odd_core.state.raw_data = vec![0xEA; 128];
        odd_core.state.block_types = vec![BlockType::Undefined; 128];
        odd_core.state.disassemble();
        odd_core.view.active_pane = ActivePane::Sprites;
        odd_core.view.sprites_cursor_index = 0;
        odd_core.view.sprites_selection_start = Some(0);
        odd_core.view.is_visual_mode = true;
        odd_core.view.hex_selection_start = Some(1);
        odd_core.view.hex_selection_start_col = 2;

        let odd_events = odd_core.apply_action(AppAction::SetLoHiAddress);
        assert!(odd_events.contains(&CoreEvent::StatusMessage(
            "Address/Word block requires even number of bytes".to_string()
        )));
        assert!(
            odd_core.state.block_types[0..63]
                .iter()
                .all(|&block_type| block_type == BlockType::Undefined)
        );
        assert_eq!(odd_core.view.sprites_selection_start, Some(0));
        assert!(odd_core.view.is_visual_mode);
        assert_eq!(odd_core.view.hex_selection_start, Some(1));
        assert_eq!(odd_core.view.hex_selection_start_col, 2);

        // 6. Pre-origin alignment padding only (`origin = $0809`, Charset slot 0) is a no-op.
        let mut padding_core = Core::new();
        padding_core.state.set_origin(Addr(0x0809));
        padding_core.state.raw_data = vec![0xEA; 32];
        padding_core.state.block_types = vec![BlockType::Undefined; 32];
        padding_core.state.disassemble();
        padding_core.view.active_pane = ActivePane::Charset;
        padding_core.view.charset_cursor_index = 0;

        let padding_events = padding_core.apply_action(AppAction::Byte);
        assert!(padding_events.is_empty());
        assert!(
            padding_core
                .state
                .block_types
                .iter()
                .all(|&block_type| block_type == BlockType::Undefined)
        );
    }

    #[test]
    fn test_selection_consuming_handlers_clear_all_companion_anchors() {
        let seed_stale_anchors = |view: &mut CoreViewState, selection_start: usize| {
            view.hex_selection_start = Some(0);
            view.hex_selection_start_col = 3;
            view.sprites_selection_start = Some(1);
            view.charset_selection_start = Some(2);
            view.bitmap_selection_start = Some(0);
            view.selection_start = Some(selection_start);
            view.is_visual_mode = true;
        };
        let assert_all_cleared = |view: &CoreViewState, label: &str| {
            assert_eq!(
                view.hex_selection_start, None,
                "{label}: hex_selection_start"
            );
            assert_eq!(
                view.hex_selection_start_col, 0,
                "{label}: hex_selection_start_col"
            );
            assert_eq!(
                view.sprites_selection_start, None,
                "{label}: sprites_selection_start"
            );
            assert_eq!(
                view.charset_selection_start, None,
                "{label}: charset_selection_start"
            );
            assert_eq!(
                view.bitmap_selection_start, None,
                "{label}: bitmap_selection_start"
            );
            assert_eq!(view.selection_start, None, "{label}: selection_start");
            assert!(!view.is_visual_mode, "{label}: is_visual_mode");
            assert!(!view.has_any_selection(), "{label}: has_any_selection");
        };

        let mut core = Core::new();
        // $1000: LDA #$10, $1002: LDA #$20, $1004: LDA $C001, $1007: NOP, $1008: NOP
        let program = vec![0xA9, 0x10, 0xA9, 0x20, 0xAD, 0x01, 0xC0, 0xEA, 0xEA];
        core.state
            .load_binary(Addr(0x1000), program)
            .expect("binary should load at $1000");
        core.state.block_types = vec![BlockType::Code; 9];
        core.state
            .create_set_user_label_command(Addr(0xC000), "tbl_base", LabelLocality::Global)
            .expect("create tbl_base label command")
            .apply(&mut core.state);
        core.state
            .create_set_user_label_command(Addr(0x1007), "buf_base", LabelLocality::Global)
            .expect("create buf_base label command")
            .apply(&mut core.state);
        core.state.disassemble();

        let index_1000 = core
            .state
            .disassembly
            .iter()
            .position(|line| line.address == Addr(0x1000) && !line.bytes.is_empty())
            .expect("line at $1000");
        let index_1002 = core
            .state
            .disassembly
            .iter()
            .position(|line| line.address == Addr(0x1002) && !line.bytes.is_empty())
            .expect("line at $1002");

        // 1. `AppAction::Scope` (`handle_add_scope`).
        core.view.cursor_index = index_1002;
        seed_stale_anchors(&mut core.view, index_1000);
        let scope_events = core.apply_action(AppAction::Scope);
        assert!(scope_events.contains(&CoreEvent::StateChanged));
        assert_all_cleared(&core.view, "Scope");

        // 2. `AppAction::PackLoHiAddress` (`handle_lo_hi_packing`).
        let index_1000 = core
            .state
            .disassembly
            .iter()
            .position(|line| line.address == Addr(0x1000) && !line.bytes.is_empty())
            .expect("line at $1000");
        let index_1002 = core
            .state
            .disassembly
            .iter()
            .position(|line| line.address == Addr(0x1002) && !line.bytes.is_empty())
            .expect("line at $1002");
        core.view.cursor_index = index_1002;
        seed_stale_anchors(&mut core.view, index_1000);
        let pack_events = core.apply_action(AppAction::PackLoHiAddress);
        assert!(pack_events.contains(&CoreEvent::StateChanged));
        assert_all_cleared(&core.view, "PackLoHiAddress");

        // 3. `AppAction::ApplySymbolicOffset` (Operand mode).
        seed_stale_anchors(&mut core.view, index_1000);
        let operand_offset_events = core.apply_action(AppAction::ApplySymbolicOffset {
            site_address: Some(Addr(0x1004)),
            site_location: None,
            target_address: Addr(0xC001),
            target_location: None,
            address_range: None,
            offset_range: None,
            input: "tbl_base + 1".to_string(),
            is_global: false,
            is_zero_page_mode: false,
        });
        assert!(operand_offset_events.contains(&CoreEvent::StateChanged));
        assert_all_cleared(&core.view, "ApplySymbolicOffset(Operand)");

        // 4. `AppAction::ApplySymbolicOffset` (Address mode).
        seed_stale_anchors(&mut core.view, index_1000);
        let address_offset_events = core.apply_action(AppAction::ApplySymbolicOffset {
            site_address: None,
            site_location: None,
            target_address: Addr(0x1007),
            target_location: None,
            address_range: Some((Addr(0x1007), Addr(0x1008))),
            offset_range: None,
            input: "buf_base".to_string(),
            is_global: true,
            is_zero_page_mode: false,
        });
        assert!(address_offset_events.contains(&CoreEvent::StateChanged));
        assert_all_cleared(&core.view, "ApplySymbolicOffset(Address)");

        // 5. `AppAction::Byte`.
        core.view.cursor_index = index_1002;
        seed_stale_anchors(&mut core.view, index_1000);
        let bytes_events = core.apply_action(AppAction::Byte);
        assert!(bytes_events.contains(&CoreEvent::StateChanged));
        assert_all_cleared(&core.view, "Byte");
    }

    #[test]
    fn test_address_region_crud_anchor_and_relocated_handlers() {
        let mut core = Core::new();
        core.state
            .load_binary(Addr(0x0800), vec![0xEA; 0x30])
            .expect("binary loads");
        // R1 at 0x10..0x20, R2 at 0x20..0x30, both at $0334
        let r1 = AddressRegion {
            id: RegionId(1),
            file_start: 0x10,
            file_end: 0x20,
            kind: RegionKind::Relocated {
                runtime_origin: Addr(0x0334),
            },
            name: Some("r1".to_string()),
            pre_label: Some("r1_src".to_string()),
            disallow_inward: false,
            disallow_outward: false,
        };
        let ev_add = core.apply_action(AppAction::AddAddressRegion(r1));
        assert!(ev_add.contains(&CoreEvent::StateChanged));
        assert_eq!(core.state.address_map.regions().len(), 1);

        // Place cursor at R1's first byte (offset 0x10) and open Shift+R dialog -> pre-populated with R1
        let r1_idx = core
            .state
            .line_index_for_location(Location::Offset(0x10))
            .expect("R1 row");
        core.view.cursor_index = r1_idx;
        let ev_dlg = core.apply_action(AppAction::OpenAddressRegionDialog);
        assert!(
            ev_dlg.iter().any(|e| matches!(
                e,
                CoreEvent::DialogRequested(DialogType::AddressRegion {
                    existing: Some(reg),
                    file_start: 0x10,
                    file_end: 0x20,
                }) if reg.id == RegionId(1)
            )),
            "expected AddressRegion dialog for R1 in {ev_dlg:?}"
        );

        // Adding R2 preserves cursor inside R1 (file_offset == 0x10), NOT jumping to R2 or Base
        let r2 = AddressRegion {
            id: RegionId(2),
            file_start: 0x20,
            file_end: 0x30,
            kind: RegionKind::Relocated {
                runtime_origin: Addr(0x0334),
            },
            name: Some("r2".to_string()),
            pre_label: None,
            disallow_inward: false,
            disallow_outward: false,
        };
        core.apply_action(AppAction::AddAddressRegion(r2));
        assert_eq!(
            core.state.disassembly[core.view.cursor_index].file_offset,
            Some(0x10)
        );
        assert_eq!(
            core.state.disassembly[core.view.cursor_index].region_id,
            Some(RegionId(1))
        );

        // Label and comment inside R1 at offset 0x10 target Location::Offset(0x10)
        core.apply_action(AppAction::ApplyLabel {
            address: Addr(0x0334),
            location: Location::Offset(0x10),
            name: "r1_entry".to_string(),
            is_local: false,
        });
        assert!(core.state.labels.contains_key(&Location::Offset(0x10)));
        assert!(!core.state.labels.contains_key(&Location::Offset(0x20)));

        // Bookmark inside R1
        core.view.cursor_index = core
            .state
            .line_index_for_location(Location::Offset(0x10))
            .expect("R1 row after label");
        core.apply_action(AppAction::ToggleBookmark);
        assert!(
            core.state
                .annotations
                .get(Location::Offset(0x10))
                .and_then(|e| e.bookmark.as_deref())
                .is_some()
        );

        // Remove R2
        let ev_rm = core.apply_action(AppAction::RemoveAddressRegion(RegionId(2)));
        assert!(ev_rm.contains(&CoreEvent::StateChanged));
        assert_eq!(core.state.address_map.regions().len(), 1);
    }

    #[test]
    fn test_nudge_scope_boundary_clamps_to_region_span() {
        let mut core = Core::new();
        core.state
            .load_binary(Addr(0x0800), vec![0xEA; 8])
            .expect("load fixture");
        core.state.block_types = vec![BlockType::Code; 8];
        core.apply_action(AppAction::AddAddressRegion(AddressRegion {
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
        }));

        // Scope covers offsets 1..=3 right up against R1 (4..8).
        core.state
            .annotations
            .add_scope(
                Location::Offset(1),
                3,
                &core.state.address_map,
                core.state.raw_data.len(),
            )
            .expect("valid scope");
        core.state.disassemble();
        core.view.cursor_index = core
            .state
            .line_index_containing_offset(2)
            .expect("offset 2 line");

        let events = core.apply_action(AppAction::NudgeScopeBoundary { expand: true });
        assert_eq!(
            core.state.annotations.scopes().get(&1),
            Some(&3),
            "scope must not expand across region boundary into R1"
        );
        assert!(events.iter().any(|e| matches!(
            e,
            CoreEvent::StatusMessage(msg) if msg.contains("Region boundary")
        )));
    }

    #[test]
    fn test_set_label_on_region_start_and_pre_label_opens_region_pre_label_dialog() {
        let mut core = Core::new();
        core.state
            .load_binary(Addr(0x0800), vec![0xEA; 16])
            .expect("binary loads");
        core.apply_action(AppAction::AddAddressRegion(AddressRegion {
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
        }));

        // Pressing `l` on `RegionStart(R1)` opens `DialogType::RegionPreLabel`.
        let start_idx = core
            .state
            .disassembly
            .iter()
            .position(|l| l.kind == DisassemblyLineKind::RegionStart(RegionId(1)))
            .expect("RegionStart row");
        core.view.cursor_index = start_idx;
        let events = core.apply_action(AppAction::SetLabel);
        assert!(
            events.iter().any(|e| matches!(
                e,
                CoreEvent::DialogRequested(DialogType::RegionPreLabel {
                    region_id: RegionId(1),
                    physical_address: Addr(0x0804),
                    initial_name,
                }) if initial_name.is_empty()
            )),
            "expected RegionPreLabel dialog on RegionStart: {events:?}"
        );

        // Submitting an empty pre-label when none is set is a no-op (no undo entry or events).
        let undo_before_empty = core.state.undo_stack.active_commands().len();
        let noop_empty = core.apply_action(AppAction::SetRegionPreLabel {
            region_id: RegionId(1),
            pre_label: Some("   ".to_string()),
        });
        assert!(
            !noop_empty.contains(&CoreEvent::StateChanged),
            "unchanged None pre_label must not emit StateChanged: {noop_empty:?}"
        );
        assert_eq!(
            core.state.undo_stack.active_commands().len(),
            undo_before_empty
        );

        // `AppAction::SetRegionPreLabel` sets `pre_label` cleanly and emits `PreLabel(R1)`.
        core.apply_action(AppAction::SetRegionPreLabel {
            region_id: RegionId(1),
            pre_label: Some("stub_src".to_string()),
        });
        assert_eq!(
            core.state
                .address_map
                .region_by_id(RegionId(1))
                .expect("R1")
                .pre_label
                .as_deref(),
            Some("stub_src")
        );

        // Submitting the identical pre-label is a no-op (no extra undo entry or StateChanged).
        let undo_before_same = core.state.undo_stack.active_commands().len();
        let noop_same = core.apply_action(AppAction::SetRegionPreLabel {
            region_id: RegionId(1),
            pre_label: Some(" stub_src ".to_string()),
        });
        assert!(
            !noop_same.contains(&CoreEvent::StateChanged),
            "unchanged pre_label must not emit StateChanged: {noop_same:?}"
        );
        assert_eq!(
            core.state.undo_stack.active_commands().len(),
            undo_before_same
        );

        // Pressing `l` on `PreLabel(R1)` pre-fills `stub_src`.
        let pre_idx = core
            .state
            .disassembly
            .iter()
            .position(|l| l.kind == DisassemblyLineKind::PreLabel(RegionId(1)))
            .expect("PreLabel row");
        core.view.cursor_index = pre_idx;
        let edit_events = core.apply_action(AppAction::SetLabel);
        assert!(
            edit_events.iter().any(|e| matches!(
                e,
                CoreEvent::DialogRequested(DialogType::RegionPreLabel {
                    region_id: RegionId(1),
                    physical_address: Addr(0x0804),
                    initial_name,
                }) if initial_name == "stub_src"
            )),
            "expected pre-filled RegionPreLabel dialog on PreLabel row: {edit_events:?}"
        );

        // Clearing `pre_label` removes it, and `Undo` restores `stub_src`.
        core.apply_action(AppAction::SetRegionPreLabel {
            region_id: RegionId(1),
            pre_label: None,
        });
        assert_eq!(
            core.state
                .address_map
                .region_by_id(RegionId(1))
                .expect("R1")
                .pre_label,
            None
        );
        core.apply_action(AppAction::Undo);
        assert_eq!(
            core.state
                .address_map
                .region_by_id(RegionId(1))
                .expect("R1")
                .pre_label
                .as_deref(),
            Some("stub_src")
        );
    }

    #[test]
    fn test_auto_pre_label_actions_find_refs_rename_clear_undo_and_jump() {
        let mut core = Core::new();
        // Base [0..4) @ $0801: LDA $0805,X (BD 05 08), RTS (60)
        // R1 [4..6) @ $0334 (phys $0805, pre_label: None): NOP, RTS
        core.state
            .load_binary(Addr(0x0801), vec![0xBD, 0x05, 0x08, 0x60, 0xEA, 0x60])
            .expect("binary loads");
        core.state.block_types = vec![BlockType::Code; 6];
        core.apply_action(AppAction::AddAddressRegion(AddressRegion {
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
        }));

        // 1. Auto PreLabel row `f_0805` is emitted with x-ref to $0801.
        let auto_pre_idx = core
            .state
            .disassembly
            .iter()
            .position(|l| l.kind == DisassemblyLineKind::PreLabel(RegionId(1)))
            .expect("Auto PreLabel(R1) line");
        assert_eq!(
            core.state.disassembly[auto_pre_idx].label.as_deref(),
            Some("f_0805")
        );
        assert!(
            core.state.disassembly[auto_pre_idx]
                .comment
                .contains("x-ref: $0801")
        );

        // 2. Pressing `x` (FindReferences) on the auto PreLabel opens DialogType::FindReferences with Location::PreLabel(R1).
        core.view.cursor_index = auto_pre_idx;
        let xref_events = core.apply_action(AppAction::FindReferences);
        assert!(
            xref_events.iter().any(|e| matches!(
                e,
                CoreEvent::DialogRequested(DialogType::FindReferences {
                    address: Addr(0x0805),
                    target: Location::PreLabel(RegionId(1)),
                })
            )),
            "Expected Location::PreLabel(R1): {xref_events:?}"
        );

        // 3. Pressing `l` (SetLabel) on the auto PreLabel opens RegionPreLabel with empty initial_name.
        let label_events = core.apply_action(AppAction::SetLabel);
        assert!(
            label_events.iter().any(|e| matches!(
                e,
                CoreEvent::DialogRequested(DialogType::RegionPreLabel {
                    region_id: RegionId(1),
                    physical_address: Addr(0x0805),
                    initial_name,
                }) if initial_name.is_empty()
            )),
            "Expected empty initial_name for auto PreLabel: {label_events:?}"
        );

        // 4. Setting a custom pre_label overrides `f_0805`; clearing it reverts to `f_0805` (with Undo).
        core.apply_action(AppAction::SetRegionPreLabel {
            region_id: RegionId(1),
            pre_label: Some("copy_src".to_string()),
        });
        assert_eq!(
            core.state.effective_pre_label(RegionId(1)),
            Some("copy_src"),
            "explicit pre_label should override auto f_0805"
        );

        core.apply_action(AppAction::SetRegionPreLabel {
            region_id: RegionId(1),
            pre_label: None,
        });
        assert_eq!(
            core.state.effective_pre_label(RegionId(1)),
            Some("f_0805"),
            "clearing explicit pre_label should revert to auto f_0805"
        );

        core.apply_action(AppAction::Undo);
        assert_eq!(
            core.state.effective_pre_label(RegionId(1)),
            Some("copy_src"),
            "undoing clear should restore explicit copy_src"
        );

        // 5. Jumping to operand from `lda copy_src,x` ($0801) lands on PreLabel(R1).
        let copy_idx = core
            .state
            .disassembly
            .iter()
            .position(|l| l.file_offset == Some(0))
            .expect("copy instruction at offset 0");
        core.view.cursor_index = copy_idx;
        core.apply_action(AppAction::JumpToOperand);
        assert_eq!(
            core.state.disassembly[core.view.cursor_index].kind,
            DisassemblyLineKind::PreLabel(RegionId(1)),
            "jumping from lda copy_src,x should land on PreLabel(R1)"
        );
    }

    #[test]
    fn test_scope_opens_edit_dialog_when_cursor_inside_or_on_boundary_and_updates_atomically() {
        let mut core = Core::new();
        // 8 NOPs at $0800..=$0807; bytes 2..6 inside relocated region R1 ($0334..=$0337)
        core.state
            .load_binary(Addr(0x0800), vec![0xEA; 8])
            .expect("load fixture");
        core.state.block_types = vec![BlockType::Code; 8];
        core.state
            .create_add_region_command(AddressRegion {
                id: RegionId(1),
                file_start: 2,
                file_end: 6,
                kind: RegionKind::Relocated {
                    runtime_origin: Addr(0x0334),
                },
                name: None,
                pre_label: None,
                disallow_inward: false,
                disallow_outward: false,
            })
            .expect("add R1")
            .apply(&mut core.state);
        core.state
            .create_add_scope_command(3, 4)
            .expect("add scope in R1")
            .command
            .apply(&mut core.state);
        core.state.disassemble();
        core.view.active_pane = ActivePane::Disassembly;

        // 1. Cursor inside R1 scope (offset 4) emits DialogType::Scope with runtime addresses $0335..=$0336.
        let off4_idx = core
            .state
            .disassembly
            .iter()
            .position(|l| l.file_offset == Some(4))
            .expect("offset 4 row");
        core.view.cursor_index = off4_idx;
        let events = core.apply_action(AppAction::Scope);
        assert!(
            events.iter().any(|e| matches!(
                e,
                CoreEvent::DialogRequested(DialogType::Scope {
                    start_offset: 3,
                    start_addr: Addr(0x0335),
                    end_addr: Addr(0x0336),
                    initial_label,
                }) if initial_label == "scope_0335"
            )),
            "expected DialogType::Scope inside R1, got: {events:?}"
        );

        // 2. Cursor on opening `.block` delimiter line (above offset 3) also opens DialogType::Scope.
        let block_idx = off4_idx
            .checked_sub(2)
            .filter(|&i| core.state.disassembly[i].file_offset.is_none())
            .or_else(|| {
                let off3_idx = core
                    .state
                    .disassembly
                    .iter()
                    .position(|l| l.file_offset == Some(3))
                    .expect("offset 3 row");
                off3_idx.checked_sub(1)
            })
            .expect("block delimiter row");
        core.view.cursor_index = block_idx;
        assert!(
            core.apply_action(AppAction::Scope).iter().any(|e| matches!(
                e,
                CoreEvent::DialogRequested(DialogType::Scope {
                    start_offset: 3,
                    ..
                })
            )),
            "expected DialogType::Scope on scope delimiter line"
        );

        // 3. AppAction::UpdateScope moves start+end and sets label atomically, with clean Undo.
        let update_events = core.apply_action(AppAction::UpdateScope {
            old_start: 3,
            new_start: 2,
            new_end: 5,
            label_update: ScopeLabelUpdate::Set(Some("drive_irq".to_string())),
        });
        assert!(
            update_events
                .iter()
                .any(|e| matches!(e, CoreEvent::StatusMessage(m) if m.contains("$0334-$0337"))),
            "expected runtime span status message, got: {update_events:?}"
        );
        assert_eq!(core.state.annotations.scopes().get(&2), Some(&5));
        assert!(!core.state.annotations.scopes().contains_key(&3));
        assert_eq!(core.state.labels[&Location::Offset(2)][0].name, "drive_irq");

        core.apply_action(AppAction::Undo);
        assert_eq!(core.state.annotations.scopes().get(&3), Some(&4));
        assert!(!core.state.annotations.scopes().contains_key(&2));
        assert!(!core.state.labels.contains_key(&Location::Offset(2)));

        // 4. No-op UpdateScope leaves undo stack and status clean ("Ready").
        let noop_events = core.apply_action(AppAction::UpdateScope {
            old_start: 3,
            new_start: 3,
            new_end: 4,
            label_update: ScopeLabelUpdate::Unchanged,
        });
        assert!(
            noop_events
                .iter()
                .any(|e| matches!(e, CoreEvent::StatusMessage(m) if m == "Ready")),
            "expected Ready on no-op UpdateScope, got: {noop_events:?}"
        );
    }

    #[test]
    fn test_symbolic_offset_nudge_and_tier2_handle_pre_label_and_ambiguous_overlays() {
        let mut state = AppState::new();
        // $0800: LDA $0805,X (BD 05 08) + RTS (60); R1 [4..12) @ $0334 with pre_label `stub_src` ($0804);
        // R2 [12..20) @ $0334 (creates ambiguous overlay at $0334..=$033B).
        let mut raw = vec![0xBD, 0x05, 0x08, 0x60];
        raw.extend_from_slice(&[0xEA; 16]);
        state.load_binary(Addr(0x0800), raw).expect("load fixture");
        state.block_types = vec![BlockType::Code; 20];
        state
            .create_add_region_command(AddressRegion {
                id: RegionId(1),
                file_start: 4,
                file_end: 12,
                kind: RegionKind::Relocated {
                    runtime_origin: Addr(0x0334),
                },
                name: None,
                pre_label: Some("stub_src".to_string()),
                disallow_inward: false,
                disallow_outward: false,
            })
            .expect("add R1")
            .apply(&mut state);
        state
            .create_add_region_command(AddressRegion {
                id: RegionId(2),
                file_start: 12,
                file_end: 20,
                kind: RegionKind::Relocated {
                    runtime_origin: Addr(0x0334),
                },
                name: None,
                pre_label: None,
                disallow_inward: false,
                disallow_outward: false,
            })
            .expect("add R2")
            .apply(&mut state);

        // (a) Nudging `LDA $0805,X` (+1) where `$0804` is PreLabel(R1) binds SymbolicOffsetBase::PreLabel(R1).
        let nudged = compute_nudged_symbolic_offset(
            &state,
            Some(Location::Offset(0)),
            Addr(0x0805),
            None,
            1,
            false,
        )
        .expect("nudge to PreLabel(R1)");
        assert_eq!(
            nudged,
            Some(SymbolicOffset {
                base: SymbolicOffsetBase::PreLabel(RegionId(1)),
                offset: 1,
                radix: OffsetRadix::Decimal,
            })
        );

        // (b) Nudging `LDA $0335,X` (+1) where `$0334` is ambiguous across R1/R2 returns Err.
        let amb_nudge = compute_nudged_symbolic_offset(
            &state,
            Some(Location::Offset(0)),
            Addr(0x0335),
            None,
            1,
            false,
        );
        assert!(
            amb_nudge.is_err_and(|e| e.contains("ambiguous")),
            "nudging ambiguous overlay base must fail"
        );

        // (c) Tier 2 global submission targeting PreLabel ($0804) or ambiguous ($0334) returns Err
        // instead of writing onto R1's Offset(4).
        let req_pre = SymbolicOffsetSubmission {
            site_address: Some(Addr(0x0800)),
            site_location: Some(Location::Offset(0)),
            target_address: Addr(0x0804),
            target_location: None,
            address_range: None,
            offset_range: None,
            input: "stub_src",
            is_global: true,
            is_zero_page_mode: false,
        };
        assert!(
            plan_symbolic_offset_submission(&state, &req_pre)
                .is_err_and(|e| e.contains("pre-label")),
            "Tier 2 targeting PreLabel must return Err"
        );
        assert!(
            plan_global_target_updates(
                &state,
                &[OperandTargetSite {
                    site_location: Location::Offset(0),
                    site_addr: Addr(0x0800),
                    second_pair_location: None,
                    second_pair_addr: None,
                    raw_target: Addr(0x0334),
                    is_zero_page_mode: false,
                }],
                "lbl",
                false,
                &mut SymbolicBaseCache::default(),
            )
            .is_err_and(|e| e.contains("ambiguous")),
            "Tier 2 targeting ambiguous overlay must return Err"
        );
    }

    #[test]
    fn test_handle_comment_dialog_allows_non_addressable_bytes() {
        let mut core = Core::new();
        core.state
            .load_binary(Addr(0x0800), vec![0x01, 0x02, 0x03, 0x04])
            .expect("load fixture");
        core.state.block_types = vec![BlockType::DataByte; 4];
        core.state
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
            .apply(&mut core.state);
        core.state.disassemble();
        core.view.active_pane = ActivePane::Disassembly;
        core.view.cursor_index = core
            .state
            .disassembly
            .iter()
            .position(|l| l.file_offset == Some(0))
            .expect("NA byte row");

        let events = core.apply_action(AppAction::SideComment);
        assert!(
            events.iter().any(|e| matches!(
                e,
                CoreEvent::DialogRequested(DialogType::Comment {
                    address: Addr(0x0800),
                    location: Location::Offset(0),
                    ..
                })
            )),
            "SideComment on NonAddressable byte must open DialogType::Comment: {events:?}"
        );
    }

    #[test]
    fn test_nudge_scope_boundary_includes_collapsed_block() {
        let mut core = Core::new();
        // [0..=2]: NOP, NOP, NOP; [3..=6]: collapsed DataByte; [7]: NOP
        core.state
            .load_binary(Addr(0x0800), vec![0xEA; 8])
            .expect("load fixture");
        core.state.block_types = vec![
            BlockType::Code,
            BlockType::Code,
            BlockType::Code,
            BlockType::DataByte,
            BlockType::DataByte,
            BlockType::DataByte,
            BlockType::DataByte,
            BlockType::Code,
        ];
        core.state.collapsed_blocks.push((3, 6));
        core.state
            .create_add_scope_command(0, 2)
            .expect("add scope [0..=2]")
            .command
            .apply(&mut core.state);
        core.state.disassemble();

        core.view.active_pane = ActivePane::Disassembly;
        core.view.cursor_index = core
            .state
            .line_index_containing_offset(0)
            .expect("scope start line");

        let _ = core.apply_action(AppAction::NudgeScopeBoundary { expand: true });
        assert_eq!(
            core.state.annotations.scopes().get(&0),
            Some(&6),
            "NudgeScopeBoundary expand must grow onto adjacent collapsed block [3..=6], not skip to RTS"
        );
    }

    #[test]
    fn test_line_comment_and_label_on_scope_header_base_and_relocated() {
        use crate::state::Assembler;

        struct ScopeHeaderCase {
            scope_start: usize,
            expected_addr: Addr,
            initial_comment: &'static str,
            expected_label: &'static str,
            is_relocated: bool,
        }

        for assembler in [Assembler::Tass64, Assembler::Ca65, Assembler::Kick] {
            let mut core = Core::new();
            core.state
                .load_binary(Addr(0x1000), vec![0xEA; 8])
                .expect("load 8-byte fixture");
            core.state.block_types = vec![BlockType::Code; 8];
            core.state.settings.assembler = assembler;

            core.state
                .create_add_region_command(AddressRegion {
                    id: RegionId(1),
                    file_start: 4,
                    file_end: 8,
                    kind: RegionKind::Relocated {
                        runtime_origin: Addr(0x0340),
                    },
                    name: Some("stub".to_string()),
                    pre_label: None,
                    disallow_inward: false,
                    disallow_outward: false,
                })
                .expect("add relocated region R1")
                .apply(&mut core.state);

            core.state.annotations.update(Location::Offset(0), |entry| {
                entry.scope = Some(2);
                entry.user_line_comment = Some("base scope comment".to_string());
            });
            core.state.labels.insert(
                Location::Offset(0),
                vec![Label {
                    name: "base_sub".to_string(),
                    kind: LabelKind::User,
                    label_type: LabelType::UserDefined,
                }],
            );
            core.state.annotations.update(Location::Offset(4), |entry| {
                entry.scope = Some(6);
                entry.user_line_comment = Some("reloc scope comment".to_string());
            });
            core.state.labels.insert(
                Location::Offset(4),
                vec![Label {
                    name: "reloc_sub".to_string(),
                    kind: LabelKind::User,
                    label_type: LabelType::UserDefined,
                }],
            );
            core.state.disassemble();
            core.view.active_pane = ActivePane::Disassembly;

            let (_, start_mnemonic, _) = core
                .state
                .formatter()
                .format_scope_start(None)
                .expect("assembler supports scopes");

            for ScopeHeaderCase {
                scope_start,
                expected_addr,
                initial_comment,
                expected_label,
                is_relocated,
            } in [
                ScopeHeaderCase {
                    scope_start: 0,
                    expected_addr: Addr(0x1000),
                    initial_comment: "base scope comment",
                    expected_label: "base_sub",
                    is_relocated: false,
                },
                ScopeHeaderCase {
                    scope_start: 4,
                    expected_addr: Addr(0x0340),
                    initial_comment: "reloc scope comment",
                    expected_label: "reloc_sub",
                    is_relocated: true,
                },
            ] {
                let header_idx = core
                    .state
                    .disassembly
                    .iter()
                    .position(|line| {
                        line.mnemonic == start_mnemonic
                            && line.address == expected_addr
                            && line.file_offset.is_none()
                    })
                    .expect("scope header line");
                core.view.cursor_index = header_idx;

                let comment_events = core.apply_action(AppAction::LineComment);
                assert!(
                    comment_events.iter().any(|event| matches!(
                        event,
                        CoreEvent::DialogRequested(DialogType::Comment {
                            address,
                            location,
                            current: Some(current_text),
                            kind: CommentKind::Line,
                        }) if *address == expected_addr
                            && *location == Location::Offset(scope_start)
                            && current_text == initial_comment
                    )),
                    "{assembler:?}: LineComment on scope header must open Comment dialog with existing text: {comment_events:?}"
                );

                let side_events = core.apply_action(AppAction::SideComment);
                assert!(
                    !side_events.iter().any(|event| matches!(
                        event,
                        CoreEvent::DialogRequested(DialogType::Comment { .. })
                    )),
                    "{assembler:?}: SideComment on scope header must not open Comment dialog: {side_events:?}"
                );

                let updated_comment = format!("updated comment {scope_start}");
                let _ = core.apply_action(AppAction::ApplyComment {
                    address: expected_addr,
                    location: Location::Offset(scope_start),
                    text: updated_comment.clone(),
                    kind: CommentKind::Line,
                });
                assert_eq!(
                    core.state
                        .annotations
                        .get(Location::Offset(scope_start))
                        .and_then(|entry| entry.user_line_comment.as_deref()),
                    Some(updated_comment.as_str()),
                    "{assembler:?}: annotation comment must be updated at offset {scope_start}"
                );
                assert!(
                    core.state.disassembly.iter().any(|line| {
                        line.mnemonic == start_mnemonic
                            && line.address == expected_addr
                            && line.line_comment.as_deref() == Some(updated_comment.as_str())
                    }),
                    "{assembler:?}: rebuilt scope header line must show updated line_comment"
                );

                if is_relocated {
                    let reloc_header_idx = core
                        .state
                        .disassembly
                        .iter()
                        .position(|line| {
                            line.mnemonic == start_mnemonic
                                && line.address == expected_addr
                                && line.file_offset.is_none()
                        })
                        .expect("rebuilt relocated scope header line");
                    core.view.cursor_index = reloc_header_idx;
                    let label_events = core.apply_action(AppAction::SetLabel);
                    assert!(
                        label_events.iter().any(|event| matches!(
                            event,
                            CoreEvent::DialogRequested(DialogType::Label {
                                address,
                                location,
                                initial_name,
                                is_external: false,
                                ..
                            }) if *address == expected_addr
                                && *location == Location::Offset(scope_start)
                                && initial_name == expected_label
                        )),
                        "{assembler:?}: SetLabel on relocated scope header must resolve Offset({scope_start}): {label_events:?}"
                    );
                }
            }

            let end_mnemonic = core
                .state
                .formatter()
                .format_scope_end()
                .expect("assembler supports scope end");
            let end_idx = core
                .state
                .disassembly
                .iter()
                .position(|line| line.mnemonic == end_mnemonic && line.file_offset.is_none())
                .expect("closing scope delimiter line");
            core.view.cursor_index = end_idx;
            let end_events = core.apply_action(AppAction::LineComment);
            assert!(
                !end_events.iter().any(|event| matches!(
                    event,
                    CoreEvent::DialogRequested(DialogType::Comment { .. })
                )),
                "{assembler:?}: LineComment on closing scope delimiter must not open Comment dialog: {end_events:?}"
            );
        }
    }

    #[test]
    fn apply_enum_definition_rename_and_delete_update_and_clear_usages_with_undo() {
        use crate::Core;
        use crate::state::EnumDefinition;

        let mut core = Core::new();
        core.state
            .load_binary(Addr(0x1000), vec![0xA9, 0x01, 0x60])
            .expect("load fixture");

        let colors_def = EnumDefinition {
            name: "Colors".to_string(),
            description: None,
            variants: BTreeMap::from([(1, "WHITE".to_string())]),
            source_file: None,
        };
        core.apply_action(AppAction::ApplyEnumDefinition {
            name: "Colors".to_string(),
            definition: Some(colors_def.clone()),
            rename_from: None,
        });
        Command::SetEnumUsage {
            location: Location::Offset(0),
            new_enum: Some("Colors".to_string()),
            old_enum: None,
        }
        .apply(&mut core.state);

        // Rename "Colors" -> "Palette"
        let palette_def = EnumDefinition {
            name: "Palette".to_string(),
            ..colors_def
        };
        core.apply_action(AppAction::ApplyEnumDefinition {
            name: "Palette".to_string(),
            definition: Some(palette_def),
            rename_from: Some("Colors".to_string()),
        });
        assert_eq!(
            core.state
                .annotations
                .get(Location::Offset(0))
                .and_then(|e| e.enum_usage.as_deref()),
            Some("Palette"),
            "rename must update enum_usage references"
        );
        assert!(!core.state.enums.contains_key("Colors"));
        assert!(core.state.enums.contains_key("Palette"));

        // Undo rename restores "Colors"
        core.state.undo_last_command();
        assert_eq!(
            core.state
                .annotations
                .get(Location::Offset(0))
                .and_then(|e| e.enum_usage.as_deref()),
            Some("Colors"),
            "undo rename must restore enum_usage to Colors"
        );

        // Redo rename back to "Palette"
        core.state.redo_last_command();
        assert_eq!(
            core.state
                .annotations
                .get(Location::Offset(0))
                .and_then(|e| e.enum_usage.as_deref()),
            Some("Palette")
        );

        // Delete "Palette" clears enum_usage
        core.apply_action(AppAction::ApplyEnumDefinition {
            name: "Palette".to_string(),
            definition: None,
            rename_from: None,
        });
        assert_eq!(
            core.state
                .annotations
                .get(Location::Offset(0))
                .and_then(|e| e.enum_usage.as_deref()),
            None,
            "delete must clear enum_usage references"
        );
        assert!(!core.state.enums.contains_key("Palette"));

        // Undo delete restores "Palette" and its enum_usage
        core.state.undo_last_command();
        assert_eq!(
            core.state
                .annotations
                .get(Location::Offset(0))
                .and_then(|e| e.enum_usage.as_deref()),
            Some("Palette"),
            "undo delete must restore enum_usage"
        );
        assert!(core.state.enums.contains_key("Palette"));
    }
}
