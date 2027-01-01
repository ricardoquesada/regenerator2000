//! Navigation domain action handler for cursor movement, pane toggling, search, address jumps,
//! symbolic-offset base redirection, and view settings.

use super::{ActionContext, CoreError, DomainActionHandler};
use crate::commands::Command;
use crate::disassembler::{DisassemblyLineKind, symbols};
use crate::event::{CoreEvent, DialogType};
use crate::navigation;
use crate::state::actions::AppAction;
use crate::state::search::{self, SearchFilters};
use crate::state::{Addr, AppState, BlockItem, Location, RegionKind};
use crate::view_state::{ActivePane, CoreViewState, NavigationTarget, RightPane};
use regex::Regex;

/// Handler for navigation, search, and view management actions.
#[derive(Debug, Default)]
pub struct NavigationActionHandler;

impl NavigationActionHandler {
    /// Creates a new [`NavigationActionHandler`].
    #[must_use]
    pub fn new() -> Self {
        Self
    }
}

/// Syncs the active right-pane cursor and selection from the disassembly pane when its
/// `sync_*` setting is active.
fn sync_pane_cursor_to_disassembly(ctx: &mut ActionContext<'_>) {
    use crate::navigation::{
        AlignedGridRange, sync_grid_pane_from_disassembly, sync_hex_pane_from_disassembly,
    };

    let Some(line) = ctx.state.disassembly.get(ctx.view.cursor_index) else {
        return;
    };
    let allow_cursor_sync = line.external_label_address.is_none();
    let sync_target_addr = if allow_cursor_sync {
        if let Some(off) = line.file_offset {
            Some(ctx.state.address_map.physical_addr(off))
        } else {
            match line.kind {
                DisassemblyLineKind::RegionStart(rid) | DisassemblyLineKind::PreLabel(rid) => ctx
                    .state
                    .address_map
                    .region_by_id(rid)
                    .map(|r| ctx.state.address_map.physical_addr(r.file_start)),
                DisassemblyLineKind::RegionEnd(rid) => {
                    ctx.state.address_map.region_by_id(rid).map(|r| {
                        ctx.state
                            .address_map
                            .physical_addr(r.file_end.saturating_sub(1))
                    })
                }
                DisassemblyLineKind::ScopeVariable(_) => ctx
                    .state
                    .scope_for_disassembly_index(ctx.view.cursor_index)
                    .map(|start| ctx.state.address_map.physical_addr(start)),
                DisassemblyLineKind::HeaderComment | DisassemblyLineKind::ExternalEquate(_) => None,
                _ => Some(line.address),
            }
        }
    } else {
        None
    };
    let disassembly_selection = ctx.view.selection_start;
    let disassembly_cursor = ctx.view.cursor_index;

    match ctx.view.active_pane {
        ActivePane::HexDump if ctx.state.system_config.sync_hex_dump => {
            sync_hex_pane_from_disassembly(ctx.state, ctx.view, sync_target_addr);
        }
        ActivePane::Sprites if ctx.state.system_config.sync_sprites_view => {
            let grid = AlignedGridRange::sprites(ctx.state);
            sync_grid_pane_from_disassembly(
                ctx.state,
                disassembly_selection,
                disassembly_cursor,
                sync_target_addr,
                &grid,
                &mut ctx.view.sprites_cursor_index,
                &mut ctx.view.sprites_selection_start,
            );
        }
        ActivePane::Charset if ctx.state.system_config.sync_charset_view => {
            let grid = AlignedGridRange::charset(ctx.state);
            sync_grid_pane_from_disassembly(
                ctx.state,
                disassembly_selection,
                disassembly_cursor,
                sync_target_addr,
                &grid,
                &mut ctx.view.charset_cursor_index,
                &mut ctx.view.charset_selection_start,
            );
        }
        ActivePane::Bitmap if ctx.state.system_config.sync_bitmap_view => {
            let grid = AlignedGridRange::bitmap(ctx.state);
            sync_grid_pane_from_disassembly(
                ctx.state,
                disassembly_selection,
                disassembly_cursor,
                sync_target_addr,
                &grid,
                &mut ctx.view.bitmap_cursor_index,
                &mut ctx.view.bitmap_selection_start,
            );
        }
        ActivePane::Blocks if ctx.state.system_config.sync_blocks_view && allow_cursor_sync => {
            let pos = if let Some(off) = line.file_offset {
                ctx.state.block_index_for_offset(off)
            } else {
                match line.kind {
                    DisassemblyLineKind::RegionStart(rid) | DisassemblyLineKind::PreLabel(rid) => {
                        ctx.state
                            .address_map
                            .region_by_id(rid)
                            .and_then(|r| ctx.state.block_index_for_offset(r.file_start))
                    }
                    DisassemblyLineKind::RegionEnd(rid) => {
                        ctx.state.address_map.region_by_id(rid).and_then(|r| {
                            ctx.state
                                .block_index_for_offset(r.file_end.saturating_sub(1))
                        })
                    }
                    DisassemblyLineKind::ScopeVariable(_) => ctx
                        .state
                        .scope_for_disassembly_index(ctx.view.cursor_index)
                        .and_then(|start| ctx.state.block_index_for_offset(start)),
                    _ => ctx.state.block_index_for_address(line.address),
                }
            };
            if let Some(pos) = pos {
                ctx.view.blocks_selected_index = Some(pos);
            }
        }
        _ => {}
    }
}

/// Cycles a two-layout right-hand pane (`wide -> narrow -> None -> wide`) or restores `last_pane`.
#[allow(clippy::too_many_arguments)]
fn toggle_two_column_pane(
    ctx: &mut ActionContext<'_>,
    active_pane: ActivePane,
    wide: RightPane,
    narrow: RightPane,
    last_pane: fn(&mut CoreViewState) -> &mut RightPane,
    wide_msg: &str,
    narrow_msg: &str,
    hidden_msg: &str,
) {
    use crate::navigation::AlignedGridRange;
    match ctx.view.right_pane {
        p if p == wide => {
            // Re-index the hex cursor and selection anchor from 16-byte rows to 8-byte rows.
            let reindex_hex = active_pane == ActivePane::HexDump
                && (!ctx.state.system_config.sync_hex_dump
                    || ctx.view.hex_selection_start.is_some());
            let old_grid = reindex_hex.then(|| AlignedGridRange::hex_dump(ctx.state, p));
            let old_byte_addr = old_grid.map(|grid| {
                grid.item_addr(ctx.view.hex_cursor_index)
                    + ctx.view.hex_col_cursor.min(grid.stride.saturating_sub(1))
            });
            let old_selection_addr = old_grid.and_then(|grid| {
                ctx.view.hex_selection_start.map(|row| {
                    grid.item_addr(row)
                        + ctx
                            .view
                            .hex_selection_start_col
                            .min(grid.stride.saturating_sub(1))
                })
            });

            ctx.view.right_pane = narrow;
            *last_pane(ctx.view) = narrow;
            ctx.view.active_pane = active_pane;

            if let Some(byte_addr) = old_byte_addr {
                let new_grid = AlignedGridRange::hex_dump(ctx.state, narrow);
                if let Some(row) = new_grid.index_for_addr(byte_addr) {
                    ctx.view.hex_cursor_index = row;
                    ctx.view.hex_col_cursor =
                        (byte_addr - new_grid.aligned_origin) % new_grid.stride;
                }
                if let Some(selection_addr) = old_selection_addr
                    && let Some(selection_row) = new_grid.index_for_addr(selection_addr)
                {
                    ctx.view.hex_selection_start = Some(selection_row);
                    ctx.view.hex_selection_start_col =
                        (selection_addr - new_grid.aligned_origin) % new_grid.stride;
                }
            }
            if old_byte_addr.is_none() || ctx.state.system_config.sync_hex_dump {
                sync_pane_cursor_to_disassembly(ctx);
            }
            ctx.events
                .push(CoreEvent::StatusMessage(narrow_msg.to_string()));
        }
        p if p == narrow => {
            ctx.view.right_pane = RightPane::None;
            ctx.events
                .push(CoreEvent::StatusMessage(hidden_msg.to_string()));
            if ctx.view.active_pane == active_pane {
                ctx.view.active_pane = ActivePane::Disassembly;
            }
        }
        RightPane::None => {
            ctx.view.right_pane = wide;
            *last_pane(ctx.view) = wide;
            ctx.view.active_pane = active_pane;
            sync_pane_cursor_to_disassembly(ctx);
            ctx.events
                .push(CoreEvent::StatusMessage(wide_msg.to_string()));
        }
        _ => {
            let restored = *last_pane(ctx.view);
            ctx.view.right_pane = restored;
            ctx.view.active_pane = active_pane;
            sync_pane_cursor_to_disassembly(ctx);
            let msg = if restored == narrow {
                narrow_msg
            } else {
                wide_msg
            };
            ctx.events.push(CoreEvent::StatusMessage(msg.to_string()));
        }
    }
    ctx.events.push(CoreEvent::ViewChanged);
}

/// Toggles a single-layout right-hand pane (`right_pane <-> None`) and synchronizes its cursor.
fn toggle_single_pane(
    ctx: &mut ActionContext<'_>,
    right_pane: RightPane,
    active_pane: ActivePane,
    shown_msg: &str,
    hidden_msg: &str,
) {
    if ctx.view.right_pane == right_pane {
        ctx.view.right_pane = RightPane::None;
        ctx.events
            .push(CoreEvent::StatusMessage(hidden_msg.to_string()));
        if ctx.view.active_pane == active_pane {
            ctx.view.active_pane = ActivePane::Disassembly;
        }
    } else {
        ctx.view.right_pane = right_pane;
        ctx.view.active_pane = active_pane;
        sync_pane_cursor_to_disassembly(ctx);
        ctx.events
            .push(CoreEvent::StatusMessage(shown_msg.to_string()));
    }
    ctx.events.push(CoreEvent::ViewChanged);
}

/// Jumps the disassembly cursor to `target_addr` and records navigation history.
fn handle_navigate_to_address(ctx: &mut ActionContext<'_>, target_addr: Addr) {
    navigation::perform_jump_to_address(ctx.state, ctx.view, target_addr);
    if let Some(msg) = &ctx.view.status_message {
        ctx.events.push(CoreEvent::StatusMessage(msg.clone()));
    }
    ctx.events.push(CoreEvent::ViewChanged);
}

/// Jumps the disassembly cursor to `location` and records navigation history.
fn handle_jump_to_location(ctx: &mut ActionContext<'_>, location: Location) {
    navigation::perform_jump_to_location(ctx.state, ctx.view, location);
    if let Some(msg) = &ctx.view.status_message {
        ctx.events.push(CoreEvent::StatusMessage(msg.clone()));
    }
    ctx.events.push(CoreEvent::ViewChanged);
}

/// Toggles a manual splitter at the active Blocks item or Disassembly cursor offset.
fn handle_toggle_splitter(ctx: &mut ActionContext<'_>) {
    match ctx.view.active_pane {
        ActivePane::Blocks => {
            let blocks = ctx.state.blocks_view_items();
            let Some(idx) = ctx.view.blocks_selected_index else {
                return;
            };
            let Some(&BlockItem::Block {
                start, file_start, ..
            }) = blocks.get(idx)
            else {
                return;
            };

            if ctx
                .state
                .address_map
                .region_at_offset(file_start)
                .is_some_and(|region| region.kind == RegionKind::NonAddressable)
            {
                ctx.events.push(CoreEvent::StatusMessage(
                    "Cannot toggle splitter inside a non-addressable region".to_string(),
                ));
                return;
            }

            let location = Location::Offset(file_start);
            let had_splitter = ctx.state.splitters.contains(&location);
            let command = Command::ToggleSplitter { location };
            ctx.preserve_cursor(|core| {
                command.apply(core.state);
                core.state.push_command(command);
            });

            // Re-anchor to the containing `Block` rather than calling `find_block_index_for_offset`,
            // which would select the enclosing `Scope` header instead.
            let new_items = ctx.state.blocks_view_items();
            ctx.view.blocks_selected_index = new_items
                .iter()
                .position(|item| {
                    matches!(
                        item,
                        BlockItem::Block {
                            file_start: block_start,
                            file_end: block_end,
                            ..
                        } if (*block_start..=*block_end).contains(&file_start)
                    )
                })
                .or_else(|| new_items.len().checked_sub(1).map(|last| idx.min(last)));

            let action_word = if had_splitter { "Removed" } else { "Added" };
            ctx.events.push(CoreEvent::StatusMessage(format!(
                "{action_word} splitter at ${start:04X}"
            )));
            ctx.events.push(CoreEvent::StateChanged);
        }
        ActivePane::Disassembly => {
            let Some(line) = ctx.state.disassembly.get(ctx.view.cursor_index) else {
                return;
            };
            let Some(offset) = line.file_offset else {
                return;
            };

            if ctx.state.is_line_non_addressable(line) {
                ctx.events.push(CoreEvent::StatusMessage(
                    "Cannot toggle splitter inside a non-addressable region".to_string(),
                ));
                return;
            }

            let location = Location::Offset(offset);
            let addr_label = match ctx.state.address_map.offset_to_addr(offset) {
                Some(addr) => format!("${addr:04X}"),
                None => format!("+${offset:04X}"),
            };
            let command = Command::ToggleSplitter { location };
            ctx.preserve_cursor(|core| {
                command.apply(core.state);
                core.state.push_command(command);
            });
            ctx.events.push(CoreEvent::StatusMessage(format!(
                "Toggled splitter at {addr_label}"
            )));
            ctx.events.push(CoreEvent::StateChanged);
        }
        _ => {}
    }
}

/// Resolves the single jump target [`Location`] for right-hand panes (`HexDump`, `Sprites`,
/// `Charset`, `Blocks`, and `Bitmap`).
///
/// Right-hand panes always map a physical cursor slot to one disassembly [`Location`] directly
/// instead of opening the multi-target operand picker.
#[must_use]
fn resolve_non_disassembly_jump_target(ctx: &ActionContext<'_>) -> Option<Location> {
    use crate::navigation::AlignedGridRange;

    let origin = ctx.state.origin();
    let data_len = ctx.state.raw_data.len();
    let addr_to_loc = |addr: Addr| -> Option<Location> {
        let off = addr.offset_from(origin);
        (off < data_len).then_some(Location::Offset(off))
    };

    match ctx.view.active_pane {
        ActivePane::HexDump => {
            let grid = AlignedGridRange::hex_dump(ctx.state, ctx.view.right_pane);
            grid.clamped_addr(
                grid.item_addr(ctx.view.hex_cursor_index)
                    + ctx.view.hex_col_cursor.min(grid.stride - 1),
            )
            .and_then(addr_to_loc)
        }
        ActivePane::Sprites => AlignedGridRange::sprites(ctx.state)
            .clamped_item_addr(ctx.view.sprites_cursor_index)
            .and_then(addr_to_loc),
        ActivePane::Charset => AlignedGridRange::charset(ctx.state)
            .clamped_item_addr(ctx.view.charset_cursor_index)
            .and_then(addr_to_loc),
        ActivePane::Blocks => {
            let blocks = ctx.state.blocks_view_items();
            let idx = ctx.view.blocks_selected_index.unwrap_or(0);
            blocks.get(idx).map(|item| match item {
                BlockItem::RegionHeader(region) => Location::Offset(region.file_start),
                BlockItem::Block { file_start, .. } | BlockItem::Scope { file_start, .. } => {
                    Location::Offset(*file_start)
                }
            })
        }
        ActivePane::Bitmap => AlignedGridRange::bitmap(ctx.state)
            .clamped_item_addr(ctx.view.bitmap_cursor_index)
            .and_then(addr_to_loc),
        ActivePane::Disassembly | ActivePane::Debugger => None,
    }
}

/// Jumps to the next or previous `BlockType::Undefined` region in the binary.
fn handle_jump_unexplored(ctx: &mut ActionContext<'_>, forward: bool) {
    use crate::state::BlockType;

    let block_types = &ctx.state.block_types;
    if block_types.is_empty() {
        ctx.events
            .push(CoreEvent::StatusMessage("No data loaded".to_string()));
        return;
    }

    let current_offset = ctx
        .state
        .disassembly
        .get(ctx.view.cursor_index)
        .and_then(|line| {
            line.file_offset.or_else(|| match line.kind {
                DisassemblyLineKind::RegionStart(rid) | DisassemblyLineKind::PreLabel(rid) => ctx
                    .state
                    .address_map
                    .region_by_id(rid)
                    .map(|r| r.file_start),
                DisassemblyLineKind::RegionEnd(rid) => ctx
                    .state
                    .address_map
                    .region_by_id(rid)
                    .map(|r| r.file_end.saturating_sub(1)),
                DisassemblyLineKind::HeaderComment => line
                    .region_id
                    .and_then(|rid| ctx.state.address_map.region_by_id(rid))
                    .map_or(Some(0), |r| Some(r.file_start)),
                DisassemblyLineKind::ScopeVariable(_) => {
                    ctx.state.scope_for_disassembly_index(ctx.view.cursor_index)
                }
                DisassemblyLineKind::ExternalEquate(_) => Some(0),
                _ => Some(line.address.offset_from(ctx.state.origin())),
            })
        })
        .unwrap_or(0)
        .min(block_types.len().saturating_sub(1));

    let found = if forward {
        let mut i = current_offset;
        let current_type = block_types.get(i).copied().unwrap_or(BlockType::Code);

        while i < block_types.len() && block_types[i] == current_type {
            i += 1;
        }

        while i < block_types.len() {
            if block_types[i] == BlockType::Undefined {
                break;
            }
            i += 1;
        }

        if i < block_types.len() { Some(i) } else { None }
    } else if current_offset == 0 {
        None
    } else {
        let mut i = current_offset - 1;

        if block_types.get(current_offset) == Some(&BlockType::Undefined) {
            while block_types[i] == BlockType::Undefined {
                if i == 0 {
                    ctx.events.push(CoreEvent::StatusMessage(
                        "No previous unexplored block".to_string(),
                    ));
                    return;
                }
                i -= 1;
            }
        }

        loop {
            if block_types[i] == BlockType::Undefined {
                while i > 0 && block_types[i - 1] == BlockType::Undefined {
                    i -= 1;
                }
                break;
            }
            if i == 0 {
                ctx.events.push(CoreEvent::StatusMessage(
                    "No previous unexplored block".to_string(),
                ));
                return;
            }
            i -= 1;
        }

        Some(i)
    };

    if let Some(offset) = found {
        navigation::perform_jump_to_location(ctx.state, ctx.view, Location::Offset(offset));
        let direction = if forward { "next" } else { "previous" };
        let label = match ctx.state.address_map.offset_to_addr(offset) {
            Some(addr) => format!("${addr:04X}"),
            None => format!("+${offset:04X}"),
        };
        ctx.events.push(CoreEvent::StatusMessage(format!(
            "Jumped to {direction} unexplored block at {label}"
        )));
        ctx.events.push(CoreEvent::ViewChanged);
    } else {
        let direction = if forward { "next" } else { "previous" };
        ctx.events.push(CoreEvent::StatusMessage(format!(
            "No {direction} unexplored block found"
        )));
    }
}

/// 1-based ordinal index and total match count for a disassembly search result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SearchMatchPosition {
    ordinal: usize,
    total: usize,
}

/// Whether a search hit wrapped past the beginning or end of the disassembly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SearchWrap {
    Direct,
    Wrapped,
}

/// Counts total matches for the active query across all disassembly lines and collapsed blocks,
/// returning the 1-based ordinal of `(target_idx, target_sub)`.
#[must_use]
fn count_search_match_position(
    state: &AppState,
    query_lower: &str,
    hex_pattern: Option<&[Option<u8>]>,
    regex: Option<&Regex>,
    filters: &SearchFilters,
    target_idx: usize,
    target_sub: usize,
) -> SearchMatchPosition {
    let mut total = 0usize;
    let mut ordinal = 1usize;

    for (idx, line) in state.disassembly.iter().enumerate() {
        let matches = search::line_matches(line, state, query_lower, hex_pattern, regex, filters);
        if !matches.is_empty() {
            for sub in matches {
                total += 1;
                if idx == target_idx && sub == target_sub {
                    ordinal = total;
                }
            }
        } else if let Some(pc) = line.file_offset
            && let Some(&(start, end)) = state.collapsed_blocks.iter().find(|(s, _)| *s == pc)
            && search::search_collapsed_content(
                state,
                start,
                end,
                query_lower,
                hex_pattern,
                regex,
                filters,
            )
        {
            total += 1;
            if idx == target_idx {
                ordinal = total;
            }
        }
    }

    SearchMatchPosition {
        ordinal,
        total: total.max(1),
    }
}

/// Formats the status bar message for a search match, including match ordinal/total and wrap hint.
#[must_use]
fn format_search_found_message(query: &str, pos: SearchMatchPosition, wrap: SearchWrap) -> String {
    match wrap {
        SearchWrap::Wrapped => format!("Found '{query}' ({}/{}, wrapped)", pos.ordinal, pos.total),
        SearchWrap::Direct => format!("Found '{query}' ({}/{})", pos.ordinal, pos.total),
    }
}

/// Searches disassembly lines and collapsed blocks in `forward` or reverse order for `last_search_query`.
fn perform_search(ctx: &mut ActionContext<'_>, forward: bool) {
    let query = ctx.view.last_search_query.clone();
    if query.is_empty() {
        ctx.events
            .push(CoreEvent::StatusMessage("No search query".to_string()));
        return;
    }

    let query_lower = query.to_lowercase();
    let disassembly_len = ctx.state.disassembly.len();
    if disassembly_len == 0 {
        return;
    }

    let start_idx = ctx.view.cursor_index;
    let start_sub = ctx.view.sub_cursor_index;

    let regex = if ctx.view.search_filters.use_regex {
        match search::compile_regex(&query) {
            Ok(re) => Some(re),
            Err(e) => {
                ctx.events
                    .push(CoreEvent::StatusMessage(format!("Invalid regex: {e}")));
                return;
            }
        }
    } else {
        None
    };

    let hex_pattern = if !ctx.view.search_filters.use_regex && ctx.view.search_filters.hex_bytes {
        search::parse_hex_pattern(&query)
    } else {
        None
    };
    let filters = &ctx.view.search_filters;

    if let Some(line) = ctx.state.disassembly.get(start_idx) {
        let matches = search::line_matches(
            line,
            ctx.state,
            &query_lower,
            hex_pattern.as_deref(),
            regex.as_ref(),
            filters,
        );

        let candidate = if forward {
            matches.into_iter().find(|&sub| sub > start_sub)
        } else {
            matches.into_iter().rev().find(|&sub| sub < start_sub)
        };

        if let Some(sub) = candidate {
            let pos = count_search_match_position(
                ctx.state,
                &query_lower,
                hex_pattern.as_deref(),
                regex.as_ref(),
                filters,
                start_idx,
                sub,
            );
            ctx.view.navigation_history.push((
                ActivePane::Disassembly,
                NavigationTarget::Index(ctx.view.cursor_index),
            ));
            ctx.view.sub_cursor_index = sub;
            ctx.events
                .push(CoreEvent::StatusMessage(format_search_found_message(
                    &query,
                    pos,
                    SearchWrap::Direct,
                )));
            ctx.events.push(CoreEvent::ViewChanged);
            return;
        }
    }

    for i in 1..disassembly_len {
        let idx = if forward {
            (start_idx + i) % disassembly_len
        } else if i <= start_idx {
            start_idx - i
        } else {
            disassembly_len - (i - start_idx)
        };

        if let Some(line) = ctx.state.disassembly.get(idx) {
            let matches = search::line_matches(
                line,
                ctx.state,
                &query_lower,
                hex_pattern.as_deref(),
                regex.as_ref(),
                filters,
            );

            if !matches.is_empty() {
                let target_sub = if forward {
                    matches[0]
                } else {
                    matches[matches.len() - 1]
                };
                let wrap = if (forward && idx < start_idx) || (!forward && idx > start_idx) {
                    SearchWrap::Wrapped
                } else {
                    SearchWrap::Direct
                };
                let pos = count_search_match_position(
                    ctx.state,
                    &query_lower,
                    hex_pattern.as_deref(),
                    regex.as_ref(),
                    filters,
                    idx,
                    target_sub,
                );
                ctx.view.navigation_history.push((
                    ActivePane::Disassembly,
                    NavigationTarget::Index(ctx.view.cursor_index),
                ));
                ctx.view.cursor_index = idx;
                ctx.view.sub_cursor_index = target_sub;
                ctx.events
                    .push(CoreEvent::StatusMessage(format_search_found_message(
                        &query, pos, wrap,
                    )));
                ctx.events.push(CoreEvent::ViewChanged);
                return;
            }

            // Collapsed blocks appear as a single summary line at their starting offset (`pc`).
            // Inspect `collapsed_blocks` via `search_collapsed_content` to match hidden lines.
            if let Some(pc) = line.file_offset
                && let Some(&(start, end)) =
                    ctx.state.collapsed_blocks.iter().find(|(s, _)| *s == pc)
                && search::search_collapsed_content(
                    ctx.state,
                    start,
                    end,
                    &query_lower,
                    hex_pattern.as_deref(),
                    regex.as_ref(),
                    filters,
                )
            {
                let wrap = if (forward && idx < start_idx) || (!forward && idx > start_idx) {
                    SearchWrap::Wrapped
                } else {
                    SearchWrap::Direct
                };
                let pos = count_search_match_position(
                    ctx.state,
                    &query_lower,
                    hex_pattern.as_deref(),
                    regex.as_ref(),
                    filters,
                    idx,
                    0,
                );
                ctx.view.navigation_history.push((
                    ActivePane::Disassembly,
                    NavigationTarget::Index(ctx.view.cursor_index),
                ));
                ctx.view.cursor_index = idx;
                ctx.view.sub_cursor_index = 0;
                ctx.events
                    .push(CoreEvent::StatusMessage(format_search_found_message(
                        &query, pos, wrap,
                    )));
                ctx.events.push(CoreEvent::ViewChanged);
                return;
            }
        }
    }

    ctx.events.push(CoreEvent::StatusMessage(format!(
        "Search string '{query}' not found"
    )));
}

impl DomainActionHandler for NavigationActionHandler {
    fn handle_action(
        &self,
        action: &AppAction,
        ctx: &mut ActionContext<'_>,
    ) -> Result<bool, CoreError> {
        match action {
            AppAction::Exit => {
                ctx.events.push(CoreEvent::QuitRequested);
                Ok(true)
            }
            AppAction::About => {
                ctx.events
                    .push(CoreEvent::DialogRequested(DialogType::About));
                ctx.events.push(CoreEvent::StatusMessage(
                    "About Regenerator 2000".to_string(),
                ));
                Ok(true)
            }
            AppAction::OpenExamples => {
                ctx.events.push(CoreEvent::OpenUrl(
                    "https://retro.moe/regenerator2000/examples/".to_string(),
                ));
                ctx.events.push(CoreEvent::StatusMessage(
                    "Opening Examples URL...".to_string(),
                ));
                Ok(true)
            }
            AppAction::OpenDocumentation => {
                ctx.events.push(CoreEvent::OpenUrl(
                    "https://retro.moe/regenerator2000/".to_string(),
                ));
                ctx.events.push(CoreEvent::StatusMessage(
                    "Opening Documentation URL...".to_string(),
                ));
                Ok(true)
            }
            AppAction::KeyboardShortcuts => {
                ctx.events
                    .push(CoreEvent::DialogRequested(DialogType::KeyboardShortcuts));
                ctx.events
                    .push(CoreEvent::StatusMessage("Keyboard Shortcuts".to_string()));
                Ok(true)
            }
            AppAction::SystemSettings => {
                ctx.events
                    .push(CoreEvent::DialogRequested(DialogType::Settings));
                ctx.events
                    .push(CoreEvent::StatusMessage("System Settings".to_string()));
                Ok(true)
            }
            AppAction::StartMcpServer => {
                if ctx.state.mcp_server_running {
                    ctx.events.push(CoreEvent::StatusMessage(
                        "MCP server is already running.".to_string(),
                    ));
                } else {
                    ctx.events.push(CoreEvent::StartMcpServerRequested);
                }
                Ok(true)
            }
            AppAction::StopMcpServer => {
                if !ctx.state.mcp_server_running {
                    ctx.events.push(CoreEvent::StatusMessage(
                        "MCP server is not running.".to_string(),
                    ));
                } else {
                    ctx.events.push(CoreEvent::StopMcpServerRequested);
                }
                Ok(true)
            }
            AppAction::DocumentSettings => {
                ctx.events
                    .push(CoreEvent::DialogRequested(DialogType::DocumentSettings));
                ctx.events
                    .push(CoreEvent::StatusMessage("Document Settings".to_string()));
                Ok(true)
            }
            AppAction::JumpToAddress => {
                ctx.events
                    .push(CoreEvent::DialogRequested(DialogType::JumpToAddress));
                ctx.events
                    .push(CoreEvent::StatusMessage("Enter address (Hex)".to_string()));
                Ok(true)
            }
            AppAction::JumpToLine => {
                ctx.events
                    .push(CoreEvent::DialogRequested(DialogType::JumpToLine));
                ctx.events.push(CoreEvent::StatusMessage(
                    "Enter Line Number (Dec)".to_string(),
                ));
                Ok(true)
            }
            AppAction::JumpNextUnexplored => {
                handle_jump_unexplored(ctx, true);
                Ok(true)
            }
            AppAction::JumpPrevUnexplored => {
                handle_jump_unexplored(ctx, false);
                Ok(true)
            }
            AppAction::Search => {
                ctx.events
                    .push(CoreEvent::DialogRequested(DialogType::Search {
                        query: ctx.view.last_search_query.clone(),
                        filters: ctx.view.search_filters.clone(),
                    }));
                ctx.events
                    .push(CoreEvent::StatusMessage("Search...".to_string()));
                Ok(true)
            }
            AppAction::GoToSymbol => {
                ctx.events
                    .push(CoreEvent::DialogRequested(DialogType::GoToSymbol));
                ctx.events
                    .push(CoreEvent::StatusMessage("Go to Symbol...".to_string()));
                Ok(true)
            }
            AppAction::ToggleHexDump => {
                toggle_two_column_pane(
                    ctx,
                    ActivePane::HexDump,
                    RightPane::HexDump16,
                    RightPane::HexDump8,
                    |v| &mut v.last_hexdump_pane,
                    "Hex Dump View (16 columns)",
                    "Hex Dump View (8 columns)",
                    "Hex Dump View Hidden",
                );
                Ok(true)
            }
            AppAction::ToggleSpritesView => {
                use crate::view_state::RightPane;
                toggle_two_column_pane(
                    ctx,
                    ActivePane::Sprites,
                    RightPane::Sprites2Col,
                    RightPane::Sprites1Col,
                    |v| &mut v.last_sprites_pane,
                    "Sprites View (2 columns)",
                    "Sprites View (1 column)",
                    "Sprites View Hidden",
                );
                Ok(true)
            }
            AppAction::ToggleCharsetView => {
                use crate::view_state::RightPane;
                toggle_two_column_pane(
                    ctx,
                    ActivePane::Charset,
                    RightPane::Charset8Col,
                    RightPane::Charset4Col,
                    |v| &mut v.last_charset_pane,
                    "Charset View (8 columns)",
                    "Charset View (4 columns)",
                    "Charset View Hidden",
                );
                Ok(true)
            }
            AppAction::ToggleBitmapView => {
                toggle_single_pane(
                    ctx,
                    RightPane::Bitmap,
                    ActivePane::Bitmap,
                    "Bitmap View Shown",
                    "Bitmap View Hidden",
                );
                Ok(true)
            }
            AppAction::NavigateToAddress(target_addr) => {
                let mut targets = ctx.state.jump_targets_for_address(*target_addr);
                match targets.len() {
                    0 => handle_navigate_to_address(ctx, *target_addr),
                    1 => {
                        if let Some(target) = targets.pop() {
                            if let Some(loc) = target.target_location {
                                handle_jump_to_location(ctx, loc);
                            } else {
                                handle_navigate_to_address(ctx, target.target_address);
                            }
                        }
                    }
                    _ => {
                        ctx.events
                            .push(CoreEvent::DialogRequested(DialogType::JumpToOperand {
                                source_address: *target_addr,
                                targets,
                            }));
                    }
                }
                Ok(true)
            }
            AppAction::JumpToLocation(location) => {
                handle_jump_to_location(ctx, *location);
                Ok(true)
            }
            AppAction::ToggleSplitter => {
                handle_toggle_splitter(ctx);
                Ok(true)
            }
            AppAction::FindNext => {
                perform_search(ctx, true);
                Ok(true)
            }
            AppAction::FindPrevious => {
                perform_search(ctx, false);
                Ok(true)
            }
            AppAction::FindReferences => {
                if let Some(line) = ctx.state.disassembly.get(ctx.view.cursor_index) {
                    let resolved = match line.kind {
                        DisassemblyLineKind::PreLabel(rid) => {
                            let addr = ctx
                                .state
                                .address_map
                                .region_by_id(rid)
                                .map_or(line.address, |r| {
                                    ctx.state.address_map.physical_addr(r.file_start)
                                });
                            Some((addr, Location::PreLabel(rid)))
                        }
                        DisassemblyLineKind::RegionStart(_)
                        | DisassemblyLineKind::RegionEnd(_)
                        | DisassemblyLineKind::HeaderComment => None,
                        _ if (line.file_offset.is_none()
                            && line.external_label_address.is_none())
                            || ctx.state.is_line_non_addressable(line) =>
                        {
                            None
                        }
                        _ => {
                            let raw_loc =
                                line.location_at_sub_index(ctx.state, ctx.view.sub_cursor_index);
                            let raw_addr =
                                line.address_at_sub_index(ctx.state, ctx.view.sub_cursor_index);
                            if symbols::has_active_address_offset(
                                raw_loc,
                                &ctx.state.labels,
                                &ctx.state.annotations,
                                &ctx.state.address_map,
                            ) && let Some(sym) = ctx
                                .state
                                .annotations
                                .get(raw_loc)
                                .and_then(|e| e.address_offset)
                                .filter(|sym| sym.matches_target(raw_addr, &ctx.state.address_map))
                            {
                                let base_addr =
                                    sym.base_addr(&ctx.state.address_map).unwrap_or(raw_addr);
                                Some((base_addr, sym.base.to_location()))
                            } else {
                                Some((raw_addr, raw_loc))
                            }
                        }
                    };
                    if let Some((address, target)) = resolved {
                        ctx.events
                            .push(CoreEvent::DialogRequested(DialogType::FindReferences {
                                address,
                                target,
                            }));
                    } else {
                        ctx.events.push(CoreEvent::StatusMessage(
                            "No address or PreLabel at cursor".to_string(),
                        ));
                    }
                }
                Ok(true)
            }
            AppAction::ToggleSpriteMulticolor => {
                ctx.view.sprite_multicolor_mode = !ctx.view.sprite_multicolor_mode;
                ctx.events.push(CoreEvent::ViewChanged);
                Ok(true)
            }
            AppAction::ToggleCharsetMulticolor => {
                ctx.view.charset_multicolor_mode = !ctx.view.charset_multicolor_mode;
                ctx.events.push(CoreEvent::ViewChanged);
                Ok(true)
            }
            AppAction::ToggleBitmapMulticolor => {
                ctx.view.bitmap_multicolor_mode = !ctx.view.bitmap_multicolor_mode;
                ctx.events.push(CoreEvent::ViewChanged);
                Ok(true)
            }
            AppAction::ToggleBlocksView => {
                toggle_single_pane(
                    ctx,
                    RightPane::Blocks,
                    ActivePane::Blocks,
                    "Blocks View Shown",
                    "Blocks View Hidden",
                );
                Ok(true)
            }
            AppAction::ToggleDebuggerView => {
                toggle_single_pane(
                    ctx,
                    RightPane::Debugger,
                    ActivePane::Debugger,
                    "Debugger View Shown",
                    "Debugger View Hidden",
                );
                Ok(true)
            }
            AppAction::NavigateBack => {
                if let Some((pane, target)) = ctx.view.navigation_history.pop() {
                    ctx.view.active_pane = pane;
                    match target {
                        NavigationTarget::Address(addr) => {
                            navigation::perform_jump_to_address_no_history(
                                ctx.state,
                                ctx.view,
                                Addr(addr),
                            );
                        }
                        NavigationTarget::Location(loc) => {
                            navigation::perform_jump_to_location_no_history(
                                ctx.state, ctx.view, loc,
                            );
                        }
                        NavigationTarget::Index(idx) => match pane {
                            ActivePane::Disassembly => {
                                let max_idx = ctx.state.disassembly.len().saturating_sub(1);
                                let clamped = idx.min(max_idx);
                                ctx.view.cursor_index = clamped;
                                ctx.view.scroll_index = clamped;
                                ctx.view.scroll_sub_index = 0;
                                ctx.view.sub_cursor_index = 0;
                            }
                            ActivePane::HexDump => {
                                ctx.view.hex_cursor_index = idx;
                            }
                            ActivePane::Sprites => {
                                ctx.view.sprites_cursor_index = idx;
                            }
                            ActivePane::Charset => {
                                ctx.view.charset_cursor_index = idx;
                            }
                            ActivePane::Bitmap => {
                                ctx.view.bitmap_cursor_index = idx;
                            }
                            ActivePane::Blocks => {
                                let max_idx = ctx.state.blocks_view_items().len().saturating_sub(1);
                                ctx.view.blocks_selected_index = Some(idx.min(max_idx));
                            }
                            ActivePane::Debugger => {
                                let max_idx = ctx.state.disassembly.len().saturating_sub(1);
                                ctx.view.cursor_index = idx.min(max_idx);
                            }
                        },
                    }
                    let msg = "Navigated back".to_string();
                    ctx.view.status_message = Some(msg.clone());
                    ctx.events.push(CoreEvent::StatusMessage(msg));
                    ctx.events.push(CoreEvent::ViewChanged);
                } else {
                    let msg = "No history".to_string();
                    ctx.view.status_message = Some(msg.clone());
                    ctx.events.push(CoreEvent::StatusMessage(msg));
                    ctx.events.push(CoreEvent::ViewChanged);
                }
                Ok(true)
            }
            AppAction::JumpToOperand => {
                if ctx.view.active_pane == ActivePane::Disassembly {
                    let Some(line) = ctx.state.disassembly.get(ctx.view.cursor_index) else {
                        ctx.events.push(CoreEvent::StatusMessage(
                            "No valid operand to jump to".to_string(),
                        ));
                        return Ok(true);
                    };

                    // Dispatch by deduplicated destination count: 0 targets report status,
                    // 1 jumps immediately with history, and 2+ open the picker without
                    // mutating cursor position or navigation history until a target is chosen.
                    let mut targets = ctx.state.resolve_disassembly_jump_targets(line);
                    match targets.len() {
                        0 => {
                            ctx.events.push(CoreEvent::StatusMessage(
                                "No valid operand to jump to".to_string(),
                            ));
                        }
                        1 => {
                            if let Some(target) = targets.pop() {
                                if let Some(loc) = target.target_location {
                                    handle_jump_to_location(ctx, loc);
                                } else {
                                    handle_navigate_to_address(ctx, target.target_address);
                                }
                            }
                        }
                        _ => {
                            let source_address =
                                line.external_label_address.unwrap_or(line.address);
                            ctx.events.push(CoreEvent::DialogRequested(
                                DialogType::JumpToOperand {
                                    source_address,
                                    targets,
                                },
                            ));
                        }
                    }
                    return Ok(true);
                }

                if let Some(loc) = resolve_non_disassembly_jump_target(ctx) {
                    handle_jump_to_location(ctx, loc);
                } else {
                    ctx.events.push(CoreEvent::StatusMessage(
                        "No valid operand to jump to".to_string(),
                    ));
                }
                Ok(true)
            }
            AppAction::CyclePane => {
                ctx.view.active_pane = match ctx.view.active_pane {
                    ActivePane::Disassembly => match ctx.view.right_pane {
                        RightPane::None => ActivePane::Disassembly,
                        RightPane::HexDump16 | RightPane::HexDump8 => ActivePane::HexDump,
                        RightPane::Sprites2Col | RightPane::Sprites1Col => ActivePane::Sprites,
                        RightPane::Charset8Col | RightPane::Charset4Col => ActivePane::Charset,
                        RightPane::Bitmap => ActivePane::Bitmap,
                        RightPane::Blocks => ActivePane::Blocks,
                        RightPane::Debugger => ActivePane::Debugger,
                    },
                    ActivePane::HexDump
                    | ActivePane::Sprites
                    | ActivePane::Charset
                    | ActivePane::Bitmap
                    | ActivePane::Blocks
                    | ActivePane::Debugger => ActivePane::Disassembly,
                };
                ctx.events.push(CoreEvent::ViewChanged);
                Ok(true)
            }
            AppAction::HexdumpViewModeNext => {
                use crate::state::types::HexdumpViewMode;
                ctx.view.hexdump_view_mode = match ctx.view.hexdump_view_mode {
                    HexdumpViewMode::ScreencodeShifted => HexdumpViewMode::ScreencodeUnshifted,
                    HexdumpViewMode::ScreencodeUnshifted => HexdumpViewMode::PETSCIIShifted,
                    HexdumpViewMode::PETSCIIShifted => HexdumpViewMode::PETSCIIUnshifted,
                    HexdumpViewMode::PETSCIIUnshifted => HexdumpViewMode::ScreencodeShifted,
                };
                ctx.events.push(CoreEvent::StatusMessage(format!(
                    "Hex Dump Mode: {:?}",
                    ctx.view.hexdump_view_mode
                )));
                ctx.events.push(CoreEvent::ViewChanged);
                Ok(true)
            }
            AppAction::HexdumpViewModePrev => {
                use crate::state::types::HexdumpViewMode;
                ctx.view.hexdump_view_mode = match ctx.view.hexdump_view_mode {
                    HexdumpViewMode::ScreencodeShifted => HexdumpViewMode::PETSCIIUnshifted,
                    HexdumpViewMode::ScreencodeUnshifted => HexdumpViewMode::ScreencodeShifted,
                    HexdumpViewMode::PETSCIIShifted => HexdumpViewMode::ScreencodeUnshifted,
                    HexdumpViewMode::PETSCIIUnshifted => HexdumpViewMode::PETSCIIShifted,
                };
                ctx.events.push(CoreEvent::StatusMessage(format!(
                    "Hex Dump Mode: {:?}",
                    ctx.view.hexdump_view_mode
                )));
                ctx.events.push(CoreEvent::ViewChanged);
                Ok(true)
            }
            AppAction::Cancel => {
                // Clear selections across all panes so `Esc` leaves no stale anchor in inactive panes.
                if ctx.view.is_visual_mode {
                    ctx.view.clear_all_selections();
                    ctx.events
                        .push(CoreEvent::StatusMessage("Visual Mode Exited".to_string()));
                } else if ctx.view.has_any_selection() {
                    ctx.view.clear_all_selections();
                    ctx.events
                        .push(CoreEvent::StatusMessage("Selection cleared".to_string()));
                }
                ctx.events.push(CoreEvent::ViewChanged);
                Ok(true)
            }
            _ => Ok(false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::navigation::AlignedGridRange;
    use crate::state::types::HexdumpViewMode;
    use crate::state::{AddressRegion, AppState, BlockType, ImmediateFormat, RegionId, RegionKind};
    use std::iter;

    #[test]
    fn test_cycle_hexdump_view_mode() {
        let mut state = AppState::new();
        let mut view = CoreViewState::new();
        let mut events = Vec::new();
        let mut ctx = ActionContext {
            state: &mut state,
            view: &mut view,
            events: &mut events,
        };

        let handler = NavigationActionHandler::new();

        assert_eq!(
            ctx.view.hexdump_view_mode,
            HexdumpViewMode::ScreencodeShifted
        );

        // Next
        assert!(
            handler
                .handle_action(&AppAction::HexdumpViewModeNext, &mut ctx)
                .expect("HexdumpViewModeNext action should succeed")
        );
        assert_eq!(
            ctx.view.hexdump_view_mode,
            HexdumpViewMode::ScreencodeUnshifted
        );

        assert!(
            handler
                .handle_action(&AppAction::HexdumpViewModeNext, &mut ctx)
                .expect("HexdumpViewModeNext action should succeed")
        );
        assert_eq!(ctx.view.hexdump_view_mode, HexdumpViewMode::PETSCIIShifted);

        assert!(
            handler
                .handle_action(&AppAction::HexdumpViewModeNext, &mut ctx)
                .expect("HexdumpViewModeNext action should succeed")
        );
        assert_eq!(
            ctx.view.hexdump_view_mode,
            HexdumpViewMode::PETSCIIUnshifted
        );

        assert!(
            handler
                .handle_action(&AppAction::HexdumpViewModeNext, &mut ctx)
                .expect("HexdumpViewModeNext action should succeed")
        );
        assert_eq!(
            ctx.view.hexdump_view_mode,
            HexdumpViewMode::ScreencodeShifted
        );

        // Prev
        assert!(
            handler
                .handle_action(&AppAction::HexdumpViewModePrev, &mut ctx)
                .expect("HexdumpViewModePrev action should succeed")
        );
        assert_eq!(
            ctx.view.hexdump_view_mode,
            HexdumpViewMode::PETSCIIUnshifted
        );

        assert!(
            handler
                .handle_action(&AppAction::HexdumpViewModePrev, &mut ctx)
                .expect("HexdumpViewModePrev action should succeed")
        );
        assert_eq!(ctx.view.hexdump_view_mode, HexdumpViewMode::PETSCIIShifted);
    }

    #[test]
    fn test_jump_to_operand_absolute() {
        use crate::cpu::{AddressingMode, Opcode};
        use crate::disassembler::{DisassemblyLine, DisassemblyLineKind};

        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        state.raw_data = vec![0x4C, 0x34, 0x12, 0xEA];
        state.block_types = vec![BlockType::Code; 4];

        let line0 = DisassemblyLine {
            address: Addr(0x1000),
            bytes: vec![0x4C, 0x34, 0x12],
            mnemonic: "JMP".to_string(),
            operand: "$1234".to_string(),
            comment: String::new(),
            line_comment: None,
            label: None,
            opcode: Some(Opcode::new(
                "JMP",
                AddressingMode::Absolute,
                3,
                3,
                "Jump to address",
            )),
            show_bytes: true,
            target_address: None,
            external_label_address: None,
            is_collapsed: false,
            kind: DisassemblyLineKind::Instruction,
            file_offset: Some(0),
            region_id: None,
        };
        let line1 = DisassemblyLine {
            address: Addr(0x1234),
            bytes: vec![0xEA],
            mnemonic: "NOP".to_string(),
            operand: String::new(),
            comment: String::new(),
            line_comment: None,
            label: None,
            opcode: Some(Opcode::new(
                "NOP",
                AddressingMode::Implied,
                1,
                2,
                "No operation",
            )),
            show_bytes: true,
            target_address: None,
            external_label_address: None,
            is_collapsed: false,
            kind: DisassemblyLineKind::Instruction,
            file_offset: None,
            region_id: None,
        };
        state.disassembly = vec![line0, line1];

        let mut view = CoreViewState::new();
        view.active_pane = ActivePane::Disassembly;
        view.cursor_index = 0;
        let mut events = Vec::new();
        let mut ctx = ActionContext {
            state: &mut state,
            view: &mut view,
            events: &mut events,
        };

        let handler = NavigationActionHandler::new();
        let handled = handler
            .handle_action(&AppAction::JumpToOperand, &mut ctx)
            .expect("JumpToOperand action should succeed");
        assert!(handled);
        assert_eq!(ctx.view.cursor_index, 1);
        assert_eq!(
            ctx.state.disassembly[ctx.view.cursor_index].address,
            Addr(0x1234)
        );
    }

    #[test]
    fn test_jump_to_operand_relative() {
        use crate::cpu::{AddressingMode, Opcode};
        use crate::disassembler::{DisassemblyLine, DisassemblyLineKind};

        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));

        let line0 = DisassemblyLine {
            address: Addr(0x1000),
            bytes: vec![0xD0, 0x05],
            mnemonic: "BNE".to_string(),
            operand: "$1007".to_string(),
            comment: String::new(),
            line_comment: None,
            label: None,
            opcode: Some(Opcode::new(
                "BNE",
                AddressingMode::Relative,
                2,
                2,
                "Branch if not equal",
            )),
            show_bytes: true,
            target_address: None,
            external_label_address: None,
            is_collapsed: false,
            kind: DisassemblyLineKind::Instruction,
            file_offset: Some(0),
            region_id: None,
        };
        let line1 = DisassemblyLine {
            address: Addr(0x1007),
            bytes: vec![0xEA],
            mnemonic: "NOP".to_string(),
            operand: String::new(),
            comment: String::new(),
            line_comment: None,
            label: None,
            opcode: Some(Opcode::new(
                "NOP",
                AddressingMode::Implied,
                1,
                2,
                "No operation",
            )),
            show_bytes: true,
            target_address: None,
            external_label_address: None,
            is_collapsed: false,
            kind: DisassemblyLineKind::Instruction,
            file_offset: Some(7),
            region_id: None,
        };
        state.disassembly = vec![line0, line1];

        let mut view = CoreViewState::new();
        view.active_pane = ActivePane::Disassembly;
        view.cursor_index = 0;
        let mut events = Vec::new();
        let mut ctx = ActionContext {
            state: &mut state,
            view: &mut view,
            events: &mut events,
        };

        let handler = NavigationActionHandler::new();
        let handled = handler
            .handle_action(&AppAction::JumpToOperand, &mut ctx)
            .expect("JumpToOperand action should succeed");
        assert!(handled);
        assert_eq!(ctx.view.cursor_index, 1);
        assert_eq!(
            ctx.state.disassembly[ctx.view.cursor_index].address,
            Addr(0x1007)
        );
    }

    #[test]
    fn test_jump_to_operand_immediate_formatted() {
        use crate::cpu::{AddressingMode, Opcode};
        use crate::disassembler::{DisassemblyLine, DisassemblyLineKind};

        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        state.raw_data = vec![0xA9, 0x00];
        state.block_types = vec![BlockType::Code; 2];

        let line0 = DisassemblyLine {
            address: Addr(0x1000),
            bytes: vec![0xA9, 0x00],
            mnemonic: "LDA".to_string(),
            operand: "#<target".to_string(),
            comment: String::new(),
            line_comment: None,
            label: None,
            opcode: Some(Opcode::new(
                "LDA",
                AddressingMode::Immediate,
                2,
                2,
                "Load accumulator",
            )),
            show_bytes: true,
            target_address: None,
            external_label_address: None,
            is_collapsed: false,
            kind: DisassemblyLineKind::Instruction,
            file_offset: Some(0),
            region_id: None,
        };
        let line1 = DisassemblyLine {
            address: Addr(0x2000),
            bytes: vec![0xEA],
            mnemonic: "NOP".to_string(),
            operand: String::new(),
            comment: String::new(),
            line_comment: None,
            label: None,
            opcode: Some(Opcode::new(
                "NOP",
                AddressingMode::Implied,
                1,
                2,
                "No operation",
            )),
            show_bytes: true,
            target_address: None,
            external_label_address: None,
            is_collapsed: false,
            kind: DisassemblyLineKind::Instruction,
            file_offset: None,
            region_id: None,
        };
        state.disassembly = vec![line0, line1];
        state.annotations.update(Location::Offset(0), |e| {
            e.immediate_format = Some(ImmediateFormat::LowByte(Addr(0x2000)));
        });

        let mut view = CoreViewState::new();
        view.active_pane = ActivePane::Disassembly;
        view.cursor_index = 0;
        let mut events = Vec::new();
        let mut ctx = ActionContext {
            state: &mut state,
            view: &mut view,
            events: &mut events,
        };

        let handler = NavigationActionHandler::new();
        let handled = handler
            .handle_action(&AppAction::JumpToOperand, &mut ctx)
            .expect("JumpToOperand action should succeed");
        assert!(handled);
        assert_eq!(ctx.view.cursor_index, 1);
        assert_eq!(
            ctx.state.disassembly[ctx.view.cursor_index].address,
            Addr(0x2000)
        );
        assert_eq!(ctx.view.navigation_history.len(), 1);
    }

    #[test]
    fn test_jump_twice_and_navigate_back_twice() {
        use crate::cpu::{AddressingMode, Opcode};
        use crate::disassembler::{DisassemblyLine, DisassemblyLineKind};

        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));

        let line0 = DisassemblyLine {
            address: Addr(0x1000),
            bytes: vec![0x4C, 0x00, 0x20],
            mnemonic: "JMP".to_string(),
            operand: "$2000".to_string(),
            comment: String::new(),
            line_comment: None,
            label: None,
            opcode: Some(Opcode::new(
                "JMP",
                AddressingMode::Absolute,
                3,
                3,
                "Jump to address",
            )),
            show_bytes: true,
            target_address: None,
            external_label_address: None,
            is_collapsed: false,
            kind: DisassemblyLineKind::Instruction,
            file_offset: Some(0),
            region_id: None,
        };
        let line1 = DisassemblyLine {
            address: Addr(0x2000),
            bytes: vec![0x4C, 0x00, 0x30],
            mnemonic: "JMP".to_string(),
            operand: "$3000".to_string(),
            comment: String::new(),
            line_comment: None,
            label: None,
            opcode: Some(Opcode::new(
                "JMP",
                AddressingMode::Absolute,
                3,
                3,
                "Jump to address",
            )),
            show_bytes: true,
            target_address: None,
            external_label_address: None,
            is_collapsed: false,
            kind: DisassemblyLineKind::Instruction,
            file_offset: None,
            region_id: None,
        };
        let line2 = DisassemblyLine {
            address: Addr(0x3000),
            bytes: vec![0xEA],
            mnemonic: "NOP".to_string(),
            operand: String::new(),
            comment: String::new(),
            line_comment: None,
            label: None,
            opcode: Some(Opcode::new(
                "NOP",
                AddressingMode::Implied,
                1,
                2,
                "No operation",
            )),
            show_bytes: true,
            target_address: None,
            external_label_address: None,
            is_collapsed: false,
            kind: DisassemblyLineKind::Instruction,
            file_offset: None,
            region_id: None,
        };
        state.disassembly = vec![line0, line1, line2];

        let mut view = CoreViewState::new();
        view.active_pane = ActivePane::Disassembly;
        view.cursor_index = 0;
        let mut events = Vec::new();
        let mut ctx = ActionContext {
            state: &mut state,
            view: &mut view,
            events: &mut events,
        };

        let handler = NavigationActionHandler::new();

        // Initial state at $1000
        assert_eq!(ctx.view.cursor_index, 0);
        assert_eq!(ctx.view.navigation_history.len(), 0);

        // Jump 1: Enter on JMP $2000 -> moves to index 1 ($2000)
        assert!(
            handler
                .handle_action(&AppAction::JumpToOperand, &mut ctx)
                .expect("JumpToOperand action should succeed")
        );
        assert_eq!(ctx.view.cursor_index, 1);
        assert_eq!(ctx.view.navigation_history.len(), 1);

        // Jump 2: Enter on JMP $3000 -> moves to index 2 ($3000)
        assert!(
            handler
                .handle_action(&AppAction::JumpToOperand, &mut ctx)
                .expect("JumpToOperand action should succeed")
        );
        assert_eq!(ctx.view.cursor_index, 2);
        assert_eq!(ctx.view.navigation_history.len(), 2);

        // Back 1: Backspace -> returns to index 1 ($2000)
        assert!(
            handler
                .handle_action(&AppAction::NavigateBack, &mut ctx)
                .expect("NavigateBack action should succeed")
        );
        assert_eq!(ctx.view.cursor_index, 1);
        assert_eq!(ctx.view.navigation_history.len(), 1);

        // Back 2: Backspace -> returns to index 0 ($1000)
        assert!(
            handler
                .handle_action(&AppAction::NavigateBack, &mut ctx)
                .expect("NavigateBack action should succeed")
        );
        assert_eq!(ctx.view.cursor_index, 0);
        assert_eq!(ctx.view.navigation_history.len(), 0);

        // Back 3: Backspace with empty history -> stays at index 0 ($1000)
        assert!(
            handler
                .handle_action(&AppAction::NavigateBack, &mut ctx)
                .expect("NavigateBack action should succeed")
        );
        assert_eq!(ctx.view.cursor_index, 0);
        assert_eq!(ctx.view.status_message.as_deref(), Some("No history"));
    }

    #[test]
    fn test_navigate_back_to_hexdump_pane() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        state.raw_data = vec![0xEA; 64];
        state.block_types = vec![BlockType::Code; 64];
        state.disassemble();

        let mut view = CoreViewState::new();
        view.active_pane = ActivePane::HexDump;
        view.hex_cursor_index = 3;
        let mut events = Vec::new();
        let mut ctx = ActionContext {
            state: &mut state,
            view: &mut view,
            events: &mut events,
        };

        let handler = NavigationActionHandler::new();

        // Jump to disassembly address from HexDump
        assert!(
            handler
                .handle_action(&AppAction::NavigateToAddress(Addr(0x1000)), &mut ctx)
                .expect("NavigateToAddress $1000 should succeed")
        );
        assert_eq!(ctx.view.active_pane, ActivePane::Disassembly);
        assert_eq!(ctx.view.navigation_history.len(), 1);

        // Navigate back -> restores HexDump pane and hex_cursor_index
        assert!(
            handler
                .handle_action(&AppAction::NavigateBack, &mut ctx)
                .expect("NavigateBack action should succeed")
        );
        assert_eq!(ctx.view.active_pane, ActivePane::HexDump);
        assert_eq!(ctx.view.hex_cursor_index, 3);
        assert_eq!(ctx.view.navigation_history.len(), 0);
    }

    #[test]
    fn test_hexdump8_sync_and_jump_to_operand_with_unaligned_origin() {
        let mut state = AppState::new();
        state
            .load_binary(Addr(0x0801), vec![0xEA; 32])
            .expect("test binary should load");

        let mut view = CoreViewState::new();
        // Put cursor at $0810 (index 15 -> offset 15, plus padding 1 = 16 -> row 1 in 16-col, row 2 in 8-col)
        view.cursor_index = state
            .line_index_for_address(Addr(0x0810))
            .expect("line index for $0810 should exist");
        view.sub_cursor_index = 2;

        let mut events = Vec::new();
        let mut ctx = ActionContext {
            state: &mut state,
            view: &mut view,
            events: &mut events,
        };

        let handler = NavigationActionHandler::new();
        // Default right_pane is HexDump16, so first ToggleHexDump switches to HexDump8 (row 2)
        handler
            .handle_action(&AppAction::ToggleHexDump, &mut ctx)
            .expect("ToggleHexDump action should succeed");
        assert_eq!(ctx.view.right_pane, RightPane::HexDump8);
        assert_eq!(ctx.view.hex_cursor_index, 2);
        assert_eq!(ctx.view.sub_cursor_index, 2);

        // JumpToOperand from HexDump8 row 2 -> $0810
        ctx.view.cursor_index = 0;
        handler
            .handle_action(&AppAction::JumpToOperand, &mut ctx)
            .expect("JumpToOperand action should succeed");
        assert_eq!(
            ctx.state.disassembly[ctx.view.cursor_index].address,
            Addr(0x0810)
        );

        // JumpToOperand from HexDump8 row 0 (padded $0800..$0807) clamps to origin $0801
        ctx.view.active_pane = ActivePane::HexDump;
        ctx.view.hex_cursor_index = 0;
        handler
            .handle_action(&AppAction::JumpToOperand, &mut ctx)
            .expect("JumpToOperand action should succeed");
        assert_eq!(
            ctx.state.disassembly[ctx.view.cursor_index].address,
            Addr(0x0801)
        );
    }

    #[test]
    fn test_navigate_back_clamps_index_when_disassembly_shrinks() {
        let mut state = AppState::new();
        state
            .load_binary(Addr(0x1000), vec![0xEA; 4])
            .expect("test binary should load");

        let mut view = CoreViewState::new();
        view.navigation_history
            .push((ActivePane::Disassembly, NavigationTarget::Index(99)));

        let mut events = Vec::new();
        let mut ctx = ActionContext {
            state: &mut state,
            view: &mut view,
            events: &mut events,
        };

        let handler = NavigationActionHandler::new();
        handler
            .handle_action(&AppAction::NavigateBack, &mut ctx)
            .expect("NavigateBack action should succeed");
        assert_eq!(ctx.view.cursor_index, ctx.state.disassembly.len() - 1);
        assert!(
            ctx.events
                .contains(&CoreEvent::StatusMessage("Navigated back".to_string()))
        );
    }

    #[test]
    fn test_jump_to_operand_redirects_to_symbolic_offset_base_across_all_line_kinds() {
        use crate::disassembler::DisassemblyLine;
        use crate::state::{
            BlockType, ImmediateFormat, Label, LabelKind, LabelType, Location, OffsetRadix,
            SymbolicOffset, SymbolicOffsetBase,
        };

        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        // Layout ($1000..=$1040, 0x41 bytes):
        // $1000 (3): BD 2F 10          LDA $102F,X (Tier 1 -> sub_base $1030 - 1)
        // $1003 (3): AD 3A 10          LDA $103A   (Tier 2 on $103A -> struct_base $1038 + 2)
        // $1006 (2): A9 2F             LDA #$2F    (LowByte($102F) + Tier 1 -> sub_base $1030 - 1)
        // $1008 (2): 2F 10             .word $102F (BlockType::Address + Tier 1 -> sub_base $1030 - 1)
        // $100A (4): 2F 2F 10 10       LoHiAddress (2 pairs: $102F, $102F -> Tier 1 on $100A)
        // $100E..=$102F: NOPs / padding
        // $1030: EA 60                 sub_base
        // $1038..=$103B: 00 00 00 00   struct_base
        let mut raw = vec![0xEA; 0x41];
        raw[0x00..0x03].copy_from_slice(&[0xBD, 0x2F, 0x10]);
        raw[0x03..0x06].copy_from_slice(&[0xAD, 0x3A, 0x10]);
        raw[0x06..0x08].copy_from_slice(&[0xA9, 0x2F]);
        raw[0x08..0x0A].copy_from_slice(&[0x2F, 0x10]);
        raw[0x0A..0x0E].copy_from_slice(&[0x2F, 0x2F, 0x10, 0x10]);
        raw[0x31] = 0x60;
        raw[0x38..0x3C].copy_from_slice(&[0x00; 4]);
        state.raw_data = raw;

        let mut btypes = vec![BlockType::Code; 0x41];
        btypes[0x08] = BlockType::Address;
        btypes[0x09] = BlockType::Address;
        for b in &mut btypes[0x0A..0x0E] {
            *b = BlockType::LoHiAddress;
        }
        for b in &mut btypes[0x38..0x3C] {
            *b = BlockType::DataByte;
        }
        state.block_types = btypes;

        state.labels.insert(
            Location::Offset(0x30),
            vec![Label {
                name: "sub_base".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::Subroutine,
            }],
        );
        state.labels.insert(
            Location::Offset(0x38),
            vec![Label {
                name: "struct_base".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::Field,
            }],
        );

        let sub_minus_1 = SymbolicOffset {
            base: SymbolicOffsetBase::Location(Location::Offset(0x30)),
            offset: -1,
            radix: OffsetRadix::Decimal,
        };
        for site_off in [0x00, 0x06, 0x08, 0x0A, 0x0B] {
            state.annotations.update(Location::Offset(site_off), |e| {
                e.operand_offset = Some(sub_minus_1);
            });
        }
        state.annotations.update(Location::Offset(0x06), |e| {
            e.immediate_format = Some(ImmediateFormat::LowByte(Addr(0x102F)));
        });
        state.annotations.update(Location::Offset(0x3A), |e| {
            e.address_offset = Some(SymbolicOffset {
                base: SymbolicOffsetBase::Location(Location::Offset(0x38)),
                offset: 2,
                radix: OffsetRadix::Decimal,
            });
        });

        // External equate ($0FFF -> base $1000 - 1)
        state
            .annotations
            .update(Location::external_base(Addr(0x0FFF)), |e| {
                e.address_offset = Some(SymbolicOffset {
                    base: SymbolicOffsetBase::Location(Location::Offset(0)),
                    offset: -1,
                    radix: OffsetRadix::Decimal,
                });
            });

        state.perform_analysis();

        // Prepend synthetic external equate row for $0FFF to verify external equate JumpToOperand
        state.disassembly.insert(
            0,
            DisassemblyLine {
                address: Addr::ZERO,
                bytes: Vec::new(),
                mnemonic: "ext_0fff = $0fff".to_string(),
                operand: String::new(),
                comment: String::new(),
                line_comment: None,
                label: None,
                opcode: None,
                show_bytes: false,
                target_address: None,
                external_label_address: Some(Addr(0x0FFF)),
                is_collapsed: false,
                kind: DisassemblyLineKind::ExternalEquate(Addr(0x0FFF)),
                file_offset: None,
                region_id: None,
            },
        );

        let find_body_line = |s: &AppState, addr: Addr| -> usize {
            s.disassembly
                .iter()
                .position(|l| {
                    l.external_label_address.is_none() && l.address == addr && !l.bytes.is_empty()
                })
                .unwrap_or_else(|| panic!("body line for ${addr:04X} must exist"))
        };

        let cases = [
            (0usize, Addr(0x1000), "external equate $0FFF -> $1000"),
            (
                find_body_line(&state, Addr(0x1000)),
                Addr(0x1030),
                "LDA sub_base - 1,X",
            ),
            (
                find_body_line(&state, Addr(0x1003)),
                Addr(0x1038),
                "LDA struct_base + 2 (Tier 2)",
            ),
            (
                find_body_line(&state, Addr(0x1006)),
                Addr(0x1030),
                "LDA #<(sub_base - 1)",
            ),
            (
                find_body_line(&state, Addr(0x1008)),
                Addr(0x1030),
                ".word sub_base - 1",
            ),
            (
                find_body_line(&state, Addr(0x100A)),
                Addr(0x1030),
                "LoHiAddress first half (.byte <...)",
            ),
            (
                find_body_line(&state, Addr(0x100C)),
                Addr(0x1030),
                "LoHiAddress second half (.byte >...)",
            ),
        ];

        let handler = NavigationActionHandler::new();
        for (start_idx, expected_base, desc) in cases {
            let mut view = CoreViewState::new();
            view.active_pane = ActivePane::Disassembly;
            view.cursor_index = start_idx;
            let mut events = Vec::new();
            let mut ctx = ActionContext {
                state: &mut state,
                view: &mut view,
                events: &mut events,
            };

            assert!(
                handler
                    .handle_action(&AppAction::JumpToOperand, &mut ctx)
                    .expect("JumpToOperand action should succeed"),
                "{desc}"
            );
            assert_eq!(
                ctx.state.disassembly[ctx.view.cursor_index].address, expected_base,
                "JumpToOperand failed for {desc}"
            );
            assert_eq!(
                ctx.view.navigation_history.len(),
                1,
                "navigation history must be recorded for {desc}"
            );

            // Backspace returns to the originating line
            handler
                .handle_action(&AppAction::NavigateBack, &mut ctx)
                .expect("NavigateBack action should succeed");
            assert_eq!(
                ctx.view.cursor_index, start_idx,
                "NavigateBack failed for {desc}"
            );
        }
    }

    #[test]
    fn test_find_references_on_tier2_struct_field_redirects_to_base() {
        use crate::event::DialogType;
        use crate::state::{
            BlockType, Label, LabelKind, LabelType, Location, OffsetRadix, SymbolicOffset,
            SymbolicOffsetBase,
        };

        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        // $1000: AD 39 10 (LDA $1039), $1038..=$1039: struct bytes
        let mut raw = vec![0xEA; 0x40];
        raw[0..3].copy_from_slice(&[0xAD, 0x39, 0x10]);
        raw[0x38] = 0x00;
        raw[0x39] = 0x00;
        state.raw_data = raw;

        let mut btypes = vec![BlockType::Code; 0x40];
        btypes[0x38] = BlockType::DataByte;
        btypes[0x39] = BlockType::DataByte;
        state.block_types = btypes;
        state.settings.bytes_per_line = 1;

        state.labels.insert(
            Location::Offset(0x38),
            vec![Label {
                name: "struct_base".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::Field,
            }],
        );
        state.annotations.update(Location::Offset(0x39), |e| {
            e.address_offset = Some(SymbolicOffset {
                base: SymbolicOffsetBase::Location(Location::Offset(0x38)),
                offset: 1,
                radix: OffsetRadix::Decimal,
            });
        });
        state.perform_analysis();

        let field_line_idx = state
            .disassembly
            .iter()
            .position(|l| l.address == Addr(0x1039) && !l.bytes.is_empty())
            .expect("$1039 struct field line must exist");

        let mut view = CoreViewState::new();
        view.active_pane = ActivePane::Disassembly;
        view.cursor_index = field_line_idx;
        let mut events = Vec::new();
        let mut ctx = ActionContext {
            state: &mut state,
            view: &mut view,
            events: &mut events,
        };

        let handler = NavigationActionHandler::new();
        assert!(
            handler
                .handle_action(&AppAction::FindReferences, &mut ctx)
                .expect("FindReferences action should succeed")
        );
        assert!(
            ctx.events
                .contains(&CoreEvent::DialogRequested(DialogType::FindReferences {
                    address: Addr(0x1038),
                    target: Location::Offset(0x38)
                })),
            "FindReferences on Tier 2 struct field $1039 must redirect to base $1038 (Location::Offset(0x38)), got: {:?}",
            ctx.events
        );
    }

    #[test]
    fn test_jump_to_operand_ignores_plain_external_equate_and_jumps_from_external_file_equate() {
        use crate::state::{BlockType, Label, LabelKind, LabelType, Location};

        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        state.settings.all_labels = true;
        // $1000: JSR $FFD2 (20 D2 FF), $1003: RTS (60), $1004..=$1007: ExternalFile
        state.raw_data = vec![0x20, 0xD2, 0xFF, 0x60, 0xAA, 0xBB, 0xCC, 0xDD];
        state.block_types = vec![
            BlockType::Code,
            BlockType::Code,
            BlockType::Code,
            BlockType::Code,
            BlockType::ExternalFile,
            BlockType::ExternalFile,
            BlockType::ExternalFile,
            BlockType::ExternalFile,
        ];
        state.labels.insert(
            Location::external_base(Addr(0xFFD2)),
            vec![Label {
                name: "CHROUT".to_string(),
                kind: LabelKind::System,
                label_type: LabelType::Predefined,
            }],
        );
        state.labels.insert(
            Location::Offset(4),
            vec![Label {
                name: "music_init".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::UserDefined,
            }],
        );
        state.disassemble();

        let chrout_idx = state
            .disassembly
            .iter()
            .position(|l| l.external_label_address == Some(Addr(0xFFD2)))
            .expect("CHROUT preamble equate must exist");
        let ext_file_eq_idx = state
            .disassembly
            .iter()
            .position(|l| l.external_label_address == Some(Addr(0x1004)))
            .expect("ExternalFile preamble equate must exist");

        let handler = NavigationActionHandler::new();

        // 1. Enter on plain external equate `CHROUT = $ffd2` is a no-op with zero history push.
        let mut view = CoreViewState::new();
        view.active_pane = ActivePane::Disassembly;
        view.cursor_index = chrout_idx;
        let mut events = Vec::new();
        let mut ctx = ActionContext {
            state: &mut state,
            view: &mut view,
            events: &mut events,
        };
        handler
            .handle_action(&AppAction::JumpToOperand, &mut ctx)
            .expect("JumpToOperand action should succeed");
        assert_eq!(ctx.view.cursor_index, chrout_idx);
        assert!(ctx.view.navigation_history.is_empty());

        // 2. Enter on `ExternalFile` equate `music_init = $1004` jumps to the body line at $1004.
        ctx.view.cursor_index = ext_file_eq_idx;
        ctx.events.clear();
        handler
            .handle_action(&AppAction::JumpToOperand, &mut ctx)
            .expect("JumpToOperand action should succeed");
        let landed = &ctx.state.disassembly[ctx.view.cursor_index];
        assert!(landed.external_label_address.is_none());
        assert_eq!(landed.address, Addr(0x1004));
        assert_eq!(ctx.view.navigation_history.len(), 1);
    }

    #[test]
    fn test_jump_to_operand_multi_target_split_table_emits_dialog() {
        use crate::event::DialogType;
        use crate::state::BlockType;

        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        // $1000..$1004: 2-entry LoHiAddress table targeting $100A and $100C.
        // $1004..$100A: 6 NOPs.
        // $100A..$100C: LDA #$01; $100C..$100E: LDA #$02; $100E: RTS.
        let mut raw = vec![0x0A, 0x0C, 0x10, 0x10];
        raw.extend(iter::repeat_n(0xEA, 6));
        raw.extend_from_slice(&[0xA9, 0x01, 0xA9, 0x02, 0x60]);
        state.raw_data = raw;
        state.block_types = vec![BlockType::Code; state.raw_data.len()];
        for bt in &mut state.block_types[0..4] {
            *bt = BlockType::LoHiAddress;
        }
        state.disassemble();

        let lo_idx = state
            .disassembly
            .iter()
            .position(|l| l.address == Addr(0x1000) && !l.bytes.is_empty())
            .expect("disassembly line at $1000 should exist");
        let hi_idx = state
            .disassembly
            .iter()
            .position(|l| l.address == Addr(0x1002) && !l.bytes.is_empty())
            .expect("disassembly line at $1002 should exist");

        let handler = NavigationActionHandler;

        for (idx, expected_src) in [(lo_idx, Addr(0x1000)), (hi_idx, Addr(0x1002))] {
            let mut view = CoreViewState::new();
            view.cursor_index = idx;
            let mut events = Vec::new();
            let mut ctx = ActionContext {
                state: &mut state,
                view: &mut view,
                events: &mut events,
            };

            assert!(
                handler
                    .handle_action(&AppAction::JumpToOperand, &mut ctx)
                    .expect("JumpToOperand action should succeed")
            );
            assert_eq!(ctx.view.cursor_index, idx);
            assert!(ctx.view.navigation_history.is_empty());

            let dialog = ctx.events.iter().find_map(|ev| match ev {
                CoreEvent::DialogRequested(DialogType::JumpToOperand {
                    source_address,
                    targets,
                }) => Some((*source_address, targets.clone())),
                _ => None,
            });
            let (src, targets) = dialog.expect("expected JumpToOperand dialog request");
            assert_eq!(src, expected_src);
            let addrs: Vec<Addr> = targets.iter().map(|t| t.target_address).collect();
            assert_eq!(addrs, vec![Addr(0x100A), Addr(0x100C)]);
        }

        // Selecting a target from the picker via NavigateToAddress moves cursor and pushes history.
        let mut view = CoreViewState::new();
        view.cursor_index = lo_idx;
        let mut events = Vec::new();
        let mut ctx = ActionContext {
            state: &mut state,
            view: &mut view,
            events: &mut events,
        };
        assert!(
            handler
                .handle_action(&AppAction::NavigateToAddress(Addr(0x100C)), &mut ctx)
                .expect("NavigateToAddress $100C should succeed")
        );
        assert_eq!(
            ctx.state.disassembly[ctx.view.cursor_index].address,
            Addr(0x100C)
        );
        assert_eq!(ctx.view.navigation_history.len(), 1);
    }

    #[test]
    fn test_jump_to_operand_multi_word_vs_dedup_single_jumps_or_opens_dialog() {
        use crate::event::DialogType;
        use crate::state::BlockType;

        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        // $1000..$1004: .word $1010, $1014 (2 distinct targets -> dialog)
        // $1004..$1008: .word $1010, $1010 (deduplicates to 1 target -> direct jump)
        let mut raw = vec![0x10, 0x10, 0x14, 0x10, 0x10, 0x10, 0x10, 0x10];
        raw.extend(iter::repeat_n(0xEA, 16));
        state.raw_data = raw;
        state.block_types = vec![BlockType::Code; state.raw_data.len()];
        for bt in &mut state.block_types[0..8] {
            *bt = BlockType::Address;
        }
        state.splitters.insert(Location::Offset(4));
        state.disassemble();

        let multi_idx = state
            .disassembly
            .iter()
            .position(|l| l.address == Addr(0x1000) && !l.bytes.is_empty())
            .expect("disassembly line at $1000 should exist");
        let dedup_idx = state
            .disassembly
            .iter()
            .position(|l| l.address == Addr(0x1004) && !l.bytes.is_empty())
            .expect("disassembly line at $1004 should exist");

        let handler = NavigationActionHandler;

        // Multi-target .word emits JumpToOperand dialog with no history push.
        let mut view = CoreViewState::new();
        view.cursor_index = multi_idx;
        let mut events = Vec::new();
        let mut ctx = ActionContext {
            state: &mut state,
            view: &mut view,
            events: &mut events,
        };
        handler
            .handle_action(&AppAction::JumpToOperand, &mut ctx)
            .expect("JumpToOperand action should succeed");
        assert_eq!(ctx.view.cursor_index, multi_idx);
        assert!(ctx.view.navigation_history.is_empty());
        assert!(ctx.events.iter().any(|ev| matches!(
            ev,
            CoreEvent::DialogRequested(DialogType::JumpToOperand {
                source_address: Addr(0x1000),
                targets,
            }) if targets.iter().map(|t| t.target_address).collect::<Vec<_>>() == vec![Addr(0x1010), Addr(0x1014)]
        )));

        // Duplicate-target .word deduplicates to 1 target and jumps directly.
        let mut view = CoreViewState::new();
        view.cursor_index = dedup_idx;
        let mut events = Vec::new();
        let mut ctx = ActionContext {
            state: &mut state,
            view: &mut view,
            events: &mut events,
        };
        handler
            .handle_action(&AppAction::JumpToOperand, &mut ctx)
            .expect("JumpToOperand action should succeed");
        assert_eq!(
            ctx.state.disassembly[ctx.view.cursor_index].address,
            Addr(0x1010)
        );
        assert_eq!(ctx.view.navigation_history.len(), 1);
        assert!(
            !ctx.events
                .iter()
                .any(|ev| matches!(ev, CoreEvent::DialogRequested(_)))
        );
    }

    #[test]
    fn test_jump_to_operand_zero_targets_and_oob_cursor_shows_status() {
        use crate::state::BlockType;

        let handler = NavigationActionHandler;

        // 1. Line with zero targets (`NOP`).
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        state.raw_data = vec![0xEA, 0x60];
        state.block_types = vec![BlockType::Code; 2];
        state.disassemble();

        let nop_idx = state
            .disassembly
            .iter()
            .position(|l| l.address == Addr(0x1000) && !l.bytes.is_empty())
            .expect("disassembly line at $1000 should exist");

        for cursor in [nop_idx, usize::MAX] {
            let mut view = CoreViewState::new();
            view.cursor_index = cursor;
            let mut events = Vec::new();
            let mut ctx = ActionContext {
                state: &mut state,
                view: &mut view,
                events: &mut events,
            };
            assert!(
                handler
                    .handle_action(&AppAction::JumpToOperand, &mut ctx)
                    .expect("JumpToOperand action should succeed")
            );
            assert!(ctx.view.navigation_history.is_empty());
            assert!(ctx.events.contains(&CoreEvent::StatusMessage(
                "No valid operand to jump to".to_string()
            )));
            assert!(
                !ctx.events
                    .iter()
                    .any(|ev| matches!(ev, CoreEvent::DialogRequested(_)))
            );
        }

        // 2. Empty disassembly does not panic and emits status message.
        let mut empty_state = AppState::new();
        let mut view = CoreViewState::new();
        let mut events = Vec::new();
        let mut ctx = ActionContext {
            state: &mut empty_state,
            view: &mut view,
            events: &mut events,
        };
        assert!(
            handler
                .handle_action(&AppAction::JumpToOperand, &mut ctx)
                .expect("JumpToOperand action should succeed")
        );
        assert!(ctx.events.contains(&CoreEvent::StatusMessage(
            "No valid operand to jump to".to_string()
        )));
    }

    #[test]
    fn test_jump_to_operand_non_disassembly_panes_jump_without_dialog() {
        use crate::state::BlockType;

        let mut state = AppState::new();
        state.set_origin(Addr(0x2000));
        state.raw_data = vec![0xEA; 0x2000];
        state.block_types = vec![BlockType::Code; state.raw_data.len()];
        state.disassemble();

        let handler = NavigationActionHandler;

        let cases = [
            (ActivePane::HexDump, Addr(0x2010)),
            (ActivePane::Sprites, Addr(0x2040)),
            (ActivePane::Charset, Addr(0x2008)),
            (ActivePane::Bitmap, Addr(0x2000)),
            (ActivePane::Blocks, Addr(0x2000)),
        ];

        for (pane, expected_addr) in cases {
            let mut view = CoreViewState::new();
            view.active_pane = pane;
            view.hex_cursor_index = 1;
            view.sprites_cursor_index = 1;
            view.charset_cursor_index = 1;
            view.bitmap_cursor_index = 0;
            view.blocks_selected_index = Some(0);
            let mut events = Vec::new();
            let mut ctx = ActionContext {
                state: &mut state,
                view: &mut view,
                events: &mut events,
            };

            assert!(
                handler
                    .handle_action(&AppAction::JumpToOperand, &mut ctx)
                    .expect("JumpToOperand action should succeed")
            );
            assert_eq!(ctx.view.active_pane, ActivePane::Disassembly);
            assert_eq!(
                ctx.state.disassembly[ctx.view.cursor_index].address,
                expected_addr
            );
            assert_eq!(ctx.view.navigation_history.len(), 1);
            assert_eq!(ctx.view.navigation_history[0].0, pane);
            assert!(
                !ctx.events
                    .iter()
                    .any(|ev| matches!(ev, CoreEvent::DialogRequested(_)))
            );
        }
    }

    #[test]
    fn test_navigate_to_address_out_of_range_shows_status_and_keeps_history() {
        use crate::state::BlockType;

        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        state.raw_data = vec![0xEA; 8];
        state.block_types = vec![BlockType::Code; 8];
        state.disassemble();

        let start_idx = state
            .disassembly
            .iter()
            .position(|l| l.address == Addr(0x1002) && !l.bytes.is_empty())
            .expect("disassembly line at $1002 should exist");

        let mut view = CoreViewState::new();
        view.cursor_index = start_idx;
        let mut events = Vec::new();
        let mut ctx = ActionContext {
            state: &mut state,
            view: &mut view,
            events: &mut events,
        };

        let handler = NavigationActionHandler;
        assert!(
            handler
                .handle_action(&AppAction::NavigateToAddress(Addr(0xFFD2)), &mut ctx)
                .expect("NavigateToAddress $FFD2 should succeed")
        );
        assert_eq!(ctx.view.cursor_index, start_idx);
        assert!(ctx.view.navigation_history.is_empty());
        assert!(ctx.events.contains(&CoreEvent::StatusMessage(
            "Address $FFD2 out of range ($1000-$1007)".to_string()
        )));
    }

    #[test]
    fn test_toggle_views_respect_sync_config_and_floor_alignment() {
        use crate::state::BlockType;
        use crate::view_state::RightPane;

        let mut state = AppState::new();
        state.set_origin(Addr(0x0801));
        state.raw_data = vec![0xEA; 0x6000 - 0x0801];
        state.block_types = vec![BlockType::Code; state.raw_data.len()];
        state.disassemble();

        let handler = NavigationActionHandler;
        let idx_0801 = state
            .line_index_containing_address(Addr(0x0801))
            .expect("line containing $0801 should exist");
        let idx_0815 = state
            .line_index_containing_address(Addr(0x0815))
            .expect("line containing $0815 should exist");
        let idx_0840 = state
            .line_index_containing_address(Addr(0x0840))
            .expect("line containing $0840 should exist");
        let idx_0900 = state
            .line_index_containing_address(Addr(0x0900))
            .expect("line containing $0900 should exist");
        let idx_2000 = state
            .line_index_containing_address(Addr(0x2000))
            .expect("line containing $2000 should exist");

        // 1. ToggleBitmapView respects sync_bitmap_view and uses floor alignment.
        let mut view = CoreViewState::new();
        view.bitmap_cursor_index = 2;
        view.cursor_index = idx_2000;
        state.system_config.sync_bitmap_view = false;
        let mut events = Vec::new();
        {
            let mut ctx = ActionContext {
                state: &mut state,
                view: &mut view,
                events: &mut events,
            };
            handler
                .handle_action(&AppAction::ToggleBitmapView, &mut ctx)
                .expect("ToggleBitmapView action should succeed");
        }
        assert_eq!(view.right_pane, RightPane::Bitmap);
        assert_eq!(view.bitmap_cursor_index, 2);

        // Toggle off, enable sync_bitmap_view, and reopen at $2000 -> slot 1; at $0900 -> slot 0.
        state.system_config.sync_bitmap_view = true;
        {
            let mut ctx = ActionContext {
                state: &mut state,
                view: &mut view,
                events: &mut events,
            };
            handler
                .handle_action(&AppAction::ToggleBitmapView, &mut ctx)
                .expect("ToggleBitmapView action should succeed");
            assert_eq!(ctx.view.right_pane, RightPane::None);
            handler
                .handle_action(&AppAction::ToggleBitmapView, &mut ctx)
                .expect("ToggleBitmapView action should succeed");
            assert_eq!(ctx.view.bitmap_cursor_index, 1);

            handler
                .handle_action(&AppAction::ToggleBitmapView, &mut ctx)
                .expect("ToggleBitmapView action should succeed");
            ctx.view.cursor_index = idx_0900;
            handler
                .handle_action(&AppAction::ToggleBitmapView, &mut ctx)
                .expect("ToggleBitmapView action should succeed");
            assert_eq!(ctx.view.bitmap_cursor_index, 0);
        }

        // 2. ToggleSpritesView respects sync_sprites_view and uses floor alignment ($0800 base).
        view.right_pane = RightPane::None;
        view.sprites_cursor_index = 5;
        view.cursor_index = idx_0840;
        state.system_config.sync_sprites_view = false;
        {
            let mut ctx = ActionContext {
                state: &mut state,
                view: &mut view,
                events: &mut events,
            };
            handler
                .handle_action(&AppAction::ToggleSpritesView, &mut ctx)
                .expect("ToggleSpritesView action should succeed");
            assert_eq!(ctx.view.sprites_cursor_index, 5);
        }
        view.right_pane = RightPane::None;
        state.system_config.sync_sprites_view = true;
        {
            let mut ctx = ActionContext {
                state: &mut state,
                view: &mut view,
                events: &mut events,
            };
            ctx.view.cursor_index = idx_0801;
            handler
                .handle_action(&AppAction::ToggleSpritesView, &mut ctx)
                .expect("ToggleSpritesView action should succeed");
            assert_eq!(ctx.view.sprites_cursor_index, 0);

            ctx.view.right_pane = RightPane::None;
            ctx.view.cursor_index = idx_0840;
            handler
                .handle_action(&AppAction::ToggleSpritesView, &mut ctx)
                .expect("ToggleSpritesView action should succeed");
            assert_eq!(ctx.view.sprites_cursor_index, 1);
        }

        // 3. ToggleHexDump updates hex_col_cursor when synced, and preserves byte addr when unsynced.
        state.system_config.sync_hex_dump = true;
        view.right_pane = RightPane::HexDump16;
        view.cursor_index = idx_0815; // $0815 -> in HexDump8: row 2 ($0810), col 5
        {
            let mut ctx = ActionContext {
                state: &mut state,
                view: &mut view,
                events: &mut events,
            };
            handler
                .handle_action(&AppAction::ToggleHexDump, &mut ctx)
                .expect("ToggleHexDump action should succeed");
            assert_eq!(ctx.view.right_pane, RightPane::HexDump8);
            assert_eq!(ctx.view.hex_cursor_index, 2);
            assert_eq!(ctx.view.hex_col_cursor, 5);
        }

        state.system_config.sync_hex_dump = false;
        view.right_pane = RightPane::HexDump16;
        view.active_pane = ActivePane::HexDump;
        view.hex_cursor_index = 1; // $0810 + 11 = $081B
        view.hex_col_cursor = 11;
        view.cursor_index = idx_0801;
        {
            let mut ctx = ActionContext {
                state: &mut state,
                view: &mut view,
                events: &mut events,
            };
            handler
                .handle_action(&AppAction::ToggleHexDump, &mut ctx)
                .expect("ToggleHexDump action should succeed");
            assert_eq!(ctx.view.right_pane, RightPane::HexDump8);
            assert_eq!(ctx.view.hex_cursor_index, 3); // $0818
            assert_eq!(ctx.view.hex_col_cursor, 3); // $0818 + 3 = $081B
        }

        // 4. JumpToOperand from Bitmap and Sprites on unaligned origin $0801 uses floor alignment + clamping.
        let jump_cases = [
            (ActivePane::Bitmap, 0, Addr(0x0801)),
            (ActivePane::Bitmap, 1, Addr(0x2000)),
            (ActivePane::Sprites, 0, Addr(0x0801)),
            (ActivePane::Sprites, 1, Addr(0x0840)),
        ];
        for (pane, idx, expected) in jump_cases {
            let mut jump_view = CoreViewState {
                active_pane: pane,
                bitmap_cursor_index: idx,
                sprites_cursor_index: idx,
                ..CoreViewState::new()
            };
            let mut ctx = ActionContext {
                state: &mut state,
                view: &mut jump_view,
                events: &mut events,
            };
            handler
                .handle_action(&AppAction::JumpToOperand, &mut ctx)
                .expect("JumpToOperand action should succeed");
            assert_eq!(
                ctx.state.disassembly[ctx.view.cursor_index].address,
                expected
            );
        }
    }

    #[test]
    fn test_cancel_action_clears_all_companion_selections() {
        let mut state = AppState::new();
        let handler = NavigationActionHandler::new();

        // Case 1: visual mode active alongside companion anchors.
        let mut view = CoreViewState::new();
        view.is_visual_mode = true;
        view.selection_start = Some(0);
        view.sprites_selection_start = Some(1);
        view.charset_selection_start = Some(2);
        view.bitmap_selection_start = Some(0);
        view.hex_selection_start = Some(2);
        view.hex_selection_start_col = 5;

        let mut events = Vec::new();
        let mut ctx = ActionContext {
            state: &mut state,
            view: &mut view,
            events: &mut events,
        };
        assert!(
            handler
                .handle_action(&AppAction::Cancel, &mut ctx)
                .expect("Cancel action should succeed in visual mode")
        );
        assert!(!view.has_any_selection());
        assert_eq!(view.hex_selection_start_col, 0);
        assert!(
            events
                .iter()
                .any(|e| matches!(e, CoreEvent::StatusMessage(msg) if msg == "Visual Mode Exited"))
        );

        // Case 2: non-visual companion selection only.
        view.bitmap_selection_start = Some(1);
        view.hex_selection_start_col = 4;
        events.clear();
        let mut ctx = ActionContext {
            state: &mut state,
            view: &mut view,
            events: &mut events,
        };
        assert!(
            handler
                .handle_action(&AppAction::Cancel, &mut ctx)
                .expect("Cancel action should succeed with companion selection")
        );
        assert!(!view.has_any_selection());
        assert_eq!(view.hex_selection_start_col, 0);
        assert!(
            events
                .iter()
                .any(|e| matches!(e, CoreEvent::StatusMessage(msg) if msg == "Selection cleared"))
        );

        // Case 3: no active selection emits ViewChanged without selection status messages.
        events.clear();
        let mut ctx = ActionContext {
            state: &mut state,
            view: &mut view,
            events: &mut events,
        };
        assert!(
            handler
                .handle_action(&AppAction::Cancel, &mut ctx)
                .expect("Cancel action should succeed when idle")
        );
        assert!(events.contains(&CoreEvent::ViewChanged));
        assert!(!events.iter().any(|e| matches!(
            e,
            CoreEvent::StatusMessage(msg)
                if msg == "Selection cleared" || msg == "Visual Mode Exited"
        )));
    }

    #[test]
    fn test_open_documentation_and_examples_urls() {
        let mut state = AppState::new();
        let mut view = CoreViewState::new();
        let mut events = Vec::new();
        let mut ctx = ActionContext {
            state: &mut state,
            view: &mut view,
            events: &mut events,
        };
        let handler = NavigationActionHandler::new();

        assert!(
            handler
                .handle_action(&AppAction::OpenDocumentation, &mut ctx)
                .expect("OpenDocumentation action should succeed")
        );
        assert!(ctx.events.iter().any(|e| matches!(
            e,
            CoreEvent::OpenUrl(url) if url == "https://retro.moe/regenerator2000/"
        )));

        ctx.events.clear();
        assert!(
            handler
                .handle_action(&AppAction::OpenExamples, &mut ctx)
                .expect("OpenExamples action should succeed")
        );
        assert!(ctx.events.iter().any(|e| matches!(
            e,
            CoreEvent::OpenUrl(url)
                if url == "https://retro.moe/regenerator2000/examples/"
        )));
    }

    #[test]
    fn test_pane_sync_and_jump_with_overlays() {
        use crate::state::{AddressRegion, RegionKind};

        let mut state = AppState::new();
        state.set_origin(Addr(0x0800));
        // Reserve enough bytes so file_offset = 0x0FFF sits at physical $17FF (or $0801 + 0x0FFF = $1800)
        state.set_origin(Addr(0x0801));
        state.raw_data = vec![0xEA; 0x1010];
        state.block_types = vec![BlockType::Code; 0x1010];
        // $0801: JSR $0334 (20 34 03)
        state.raw_data[0..3].copy_from_slice(&[0x20, 0x34, 0x03]);

        let r1 = AddressRegion {
            id: RegionId(1),
            file_start: 0x0FFF,
            file_end: 0x1005,
            kind: RegionKind::Relocated {
                runtime_origin: Addr(0x0334),
            },
            name: Some("r1".to_string()),
            pre_label: Some("r1_src".to_string()),
            disallow_inward: false,
            disallow_outward: false,
        };
        let r2 = AddressRegion {
            id: RegionId(2),
            file_start: 0x1005,
            file_end: 0x100B,
            kind: RegionKind::Relocated {
                runtime_origin: Addr(0x0334),
            },
            name: Some("r2".to_string()),
            pre_label: None,
            disallow_inward: false,
            disallow_outward: false,
        };
        state
            .create_add_region_command(r1)
            .expect("R1")
            .apply(&mut state);
        state
            .create_add_region_command(r2)
            .expect("R2")
            .apply(&mut state);
        state.perform_analysis();

        let r1_idx = state
            .line_index_for_location(Location::Offset(0x0FFF))
            .expect("R1 row");
        let mut view = CoreViewState::new();
        view.active_pane = ActivePane::HexDump;
        view.right_pane = RightPane::HexDump16;
        view.cursor_index = r1_idx;
        let mut events = Vec::new();
        let mut ctx = ActionContext {
            state: &mut state,
            view: &mut view,
            events: &mut events,
        };

        // Test Plan §3.1: sync_pane_cursor_to_disassembly maps R1 (file_offset=0x0FFF, runtime=$0334)
        // to physical address $1800 in HexDump, and Enter from HexDump resolves back to Location::Offset(0x0FFF).
        sync_pane_cursor_to_disassembly(&mut ctx);
        let grid = AlignedGridRange::hex_dump(ctx.state, ctx.view.right_pane);
        let synced_addr = grid.item_addr(ctx.view.hex_cursor_index) + ctx.view.hex_col_cursor;
        assert_eq!(synced_addr, 0x1800);
        assert_eq!(
            resolve_non_disassembly_jump_target(&ctx),
            Some(Location::Offset(0x0FFF))
        );

        // NavigateToAddress($0334) with two overlays opens JumpToOperand picker
        let handler = NavigationActionHandler::new();
        ctx.events.clear();
        assert!(
            handler
                .handle_action(&AppAction::NavigateToAddress(Addr(0x0334)), &mut ctx)
                .expect("NavigateToAddress succeeds")
        );
        assert!(
            ctx.events.iter().any(|e| matches!(
                e,
                CoreEvent::DialogRequested(DialogType::JumpToOperand { targets, .. })
                    if targets.len() == 2
                        && targets[0].target_location == Some(Location::Offset(0x0FFF))
                        && targets[1].target_location == Some(Location::Offset(0x1005))
            )),
            "expected JumpToOperand dialog with 2 overlay targets, events={:?}",
            ctx.events
        );

        // FindReferences on PreLabel row opens DialogType::FindReferences with Location::PreLabel(RegionId(1))
        let pre_idx = ctx
            .state
            .line_index_for_pre_label(RegionId(1))
            .expect("PreLabel row");
        ctx.view.active_pane = ActivePane::Disassembly;
        ctx.view.cursor_index = pre_idx;
        ctx.events.clear();
        assert!(
            handler
                .handle_action(&AppAction::FindReferences, &mut ctx)
                .expect("FindReferences succeeds")
        );
        assert!(
            ctx.events
                .contains(&CoreEvent::DialogRequested(DialogType::FindReferences {
                    address: Addr(0x1800),
                    target: Location::PreLabel(RegionId(1))
                })),
            "expected FindReferences dialog for Location::PreLabel(R1), events={:?}",
            ctx.events
        );
    }

    #[test]
    fn test_jump_next_prev_unexplored_from_synthetic_region_rows() {
        use crate::state::{AddressRegion, BlockType, RegionId, RegionKind};

        let mut state = AppState::new();
        // Bytes: 0..2 Undefined, 2..4 Code, 4..8 Code (relocated R1 with PreLabel), 8..10 Undefined.
        state
            .load_binary(Addr(0x0800), vec![0xEA; 10])
            .expect("load fixture");
        state.block_types = vec![
            BlockType::Undefined,
            BlockType::Undefined,
            BlockType::Code,
            BlockType::Code,
            BlockType::Code,
            BlockType::Code,
            BlockType::Code,
            BlockType::Code,
            BlockType::Undefined,
            BlockType::Undefined,
        ];
        state
            .create_add_region_command(AddressRegion {
                id: RegionId(1),
                file_start: 4,
                file_end: 8,
                kind: RegionKind::Relocated {
                    runtime_origin: Addr(0x0334),
                },
                name: Some("stub".to_string()),
                pre_label: Some("stub_src".to_string()),
                disallow_inward: false,
                disallow_outward: false,
            })
            .expect("add R1")
            .apply(&mut state);
        state.disassemble();

        let pre_idx = state
            .line_index_for_pre_label(RegionId(1))
            .expect("PreLabel row");
        let start_idx = state
            .disassembly
            .iter()
            .position(
                |l| matches!(l.kind, DisassemblyLineKind::RegionStart(rid) if rid == RegionId(1)),
            )
            .expect("RegionStart row");

        let handler = NavigationActionHandler::new();
        let mut view = CoreViewState::new();
        view.active_pane = ActivePane::Disassembly;
        view.cursor_index = pre_idx;
        let mut events = Vec::new();
        let mut ctx = ActionContext {
            state: &mut state,
            view: &mut view,
            events: &mut events,
        };

        // Next unexplored from PreLabel at file_start=4 must jump forward to offset 8.
        handler
            .handle_action(&AppAction::JumpNextUnexplored, &mut ctx)
            .expect("JumpNextUnexplored succeeds");
        assert_eq!(
            ctx.state.disassembly[ctx.view.cursor_index].file_offset,
            Some(8)
        );

        // Prev unexplored from RegionStart at file_start=4 must jump backward past Code (2..4) to offset 0.
        ctx.view.cursor_index = start_idx;
        handler
            .handle_action(&AppAction::JumpPrevUnexplored, &mut ctx)
            .expect("JumpPrevUnexplored succeeds");
        assert_eq!(
            ctx.state.disassembly[ctx.view.cursor_index].file_offset,
            Some(0)
        );
    }

    #[test]
    fn test_navigate_to_address_jumps_to_pre_label_physical_address() {
        let mut state = AppState::new();
        state
            .load_binary(Addr(0x0800), vec![0xEA; 16])
            .expect("load fixture");
        state.block_types = vec![BlockType::Code; 16];
        state
            .create_add_region_command(AddressRegion {
                id: RegionId(1),
                file_start: 8,
                file_end: 16,
                kind: RegionKind::Relocated {
                    runtime_origin: Addr(0x0334),
                },
                name: None,
                pre_label: Some("r1_src".to_string()),
                disallow_inward: false,
                disallow_outward: false,
            })
            .expect("add R1")
            .apply(&mut state);
        state.disassemble();

        let handler = NavigationActionHandler::new();
        let mut view = CoreViewState::new();
        view.active_pane = ActivePane::Disassembly;
        let mut events = Vec::new();
        let mut ctx = ActionContext {
            state: &mut state,
            view: &mut view,
            events: &mut events,
        };

        handler
            .handle_action(&AppAction::NavigateToAddress(Addr(0x0808)), &mut ctx)
            .expect("NavigateToAddress succeeds");
        assert_eq!(
            ctx.state.disassembly[ctx.view.cursor_index].kind,
            DisassemblyLineKind::PreLabel(RegionId(1))
        );
    }

    #[test]
    fn test_toggle_splitter_and_find_references_reject_non_addressable_lines() {
        let mut state = AppState::new();
        state
            .load_binary(Addr(0x0800), vec![0xEA; 8])
            .expect("load fixture");
        state.block_types = vec![BlockType::DataByte; 8];
        state
            .create_add_region_command(AddressRegion {
                id: RegionId(1),
                file_start: 0,
                file_end: 8,
                kind: RegionKind::NonAddressable,
                name: None,
                pre_label: None,
                disallow_inward: false,
                disallow_outward: false,
            })
            .expect("add R1")
            .apply(&mut state);
        state.disassemble();

        let na_idx = state
            .disassembly
            .iter()
            .position(|l| l.file_offset == Some(0))
            .expect("NA byte row");

        let handler = NavigationActionHandler::new();
        let mut view = CoreViewState::new();
        view.active_pane = ActivePane::Disassembly;
        view.cursor_index = na_idx;
        let mut events = Vec::new();
        let mut ctx = ActionContext {
            state: &mut state,
            view: &mut view,
            events: &mut events,
        };

        handler
            .handle_action(&AppAction::ToggleSplitter, &mut ctx)
            .expect("ToggleSplitter returns Ok");
        assert!(ctx.state.splitters.is_empty());
        assert!(
            ctx.events
                .iter()
                .any(|e| matches!(e, CoreEvent::StatusMessage(m) if m.contains("non-addressable")))
        );

        ctx.events.clear();
        handler
            .handle_action(&AppAction::FindReferences, &mut ctx)
            .expect("FindReferences returns Ok");
        assert!(!ctx.events.iter().any(|e| matches!(
            e,
            CoreEvent::DialogRequested(DialogType::FindReferences { .. })
        )));
    }

    #[test]
    fn test_blocks_pane_toggle_splitter_removes_existing_and_keeps_block_selected_inside_scope() {
        let mut state = AppState::new();
        state
            .load_binary(Addr(0x1000), vec![0xEA; 16])
            .expect("load 16-byte fixture");
        state.block_types = vec![BlockType::Code; 16];
        state
            .annotations
            .update(Location::Offset(0), |e| e.scope = Some(15));
        state.splitters.insert(Location::Offset(8));
        state.disassemble();

        let items = state.blocks_view_items();
        assert_eq!(
            items.len(),
            3,
            "expected 1 scope + 2 split blocks, got {items:?}"
        );
        assert!(
            matches!(items[2], BlockItem::Block { file_start: 8, .. }),
            "expected split Block starting at offset 8 at index 2, got {:?}",
            items[2]
        );

        let handler = NavigationActionHandler::new();
        let mut view = CoreViewState::new();
        view.active_pane = ActivePane::Blocks;
        view.blocks_selected_index = Some(2);
        let mut events = Vec::new();
        let mut ctx = ActionContext {
            state: &mut state,
            view: &mut view,
            events: &mut events,
        };

        handler
            .handle_action(&AppAction::ToggleSplitter, &mut ctx)
            .expect("ToggleSplitter returns Ok");

        assert!(
            !ctx.state.splitters.contains(&Location::Offset(8)),
            "splitter at offset 8 should be removed, remaining: {:?}",
            ctx.state.splitters
        );
        assert_eq!(
            ctx.state.blocks_view_items().len(),
            2,
            "removing splitter should merge back to 1 scope + 1 block"
        );
        assert_eq!(
            ctx.view.blocks_selected_index,
            Some(1),
            "Selection must stay on the merged Block inside the Scope, not jump to Scope header"
        );
        assert!(
            ctx.events.iter().any(|event| matches!(
                event,
                CoreEvent::StatusMessage(msg) if msg == "Removed splitter at $1008"
            )),
            "expected removal status message in {:?}",
            ctx.events
        );
        assert!(
            ctx.events
                .iter()
                .any(|event| matches!(event, CoreEvent::StateChanged)),
            "expected StateChanged event in {:?}",
            ctx.events
        );
    }

    #[test]
    fn test_blocks_pane_toggle_splitter_adds_splitter_at_block_start() {
        let mut state = AppState::new();
        state
            .load_binary(Addr(0x1000), vec![0xEA; 16])
            .expect("load 16-byte fixture");
        state.block_types = vec![BlockType::Code; 8];
        state.block_types.extend([BlockType::DataByte; 8]);
        state.disassemble();

        let handler = NavigationActionHandler::new();
        let mut view = CoreViewState::new();
        view.active_pane = ActivePane::Blocks;
        view.blocks_selected_index = Some(1);
        let mut events = Vec::new();
        let mut ctx = ActionContext {
            state: &mut state,
            view: &mut view,
            events: &mut events,
        };

        handler
            .handle_action(&AppAction::ToggleSplitter, &mut ctx)
            .expect("ToggleSplitter returns Ok");

        assert!(
            ctx.state.splitters.contains(&Location::Offset(8)),
            "expected splitter at offset 8, got {:?}",
            ctx.state.splitters
        );
        assert_eq!(
            ctx.view.blocks_selected_index,
            Some(1),
            "expected selection to remain on block index 1"
        );
        assert!(
            ctx.events.iter().any(|event| matches!(
                event,
                CoreEvent::StatusMessage(msg) if msg == "Added splitter at $1008"
            )),
            "expected addition status message in {:?}",
            ctx.events
        );
        assert!(
            ctx.events
                .iter()
                .any(|event| matches!(event, CoreEvent::StateChanged)),
            "expected StateChanged event in {:?}",
            ctx.events
        );
    }

    #[test]
    fn test_blocks_pane_toggle_splitter_rejects_non_addressable_block() {
        let mut state = AppState::new();
        state
            .load_binary(Addr(0x0800), vec![0xEA; 8])
            .expect("load 8-byte fixture");
        state.block_types = vec![BlockType::DataByte; 8];
        state
            .create_add_region_command(AddressRegion {
                id: RegionId(1),
                file_start: 4,
                file_end: 8,
                kind: RegionKind::NonAddressable,
                name: Some("pad".to_string()),
                pre_label: None,
                disallow_inward: false,
                disallow_outward: false,
            })
            .expect("add R1")
            .apply(&mut state);
        state.disassemble();

        let non_addressable_idx = state
            .blocks_view_items()
            .iter()
            .position(|item| matches!(item, BlockItem::Block { file_start: 4, .. }))
            .expect("non-addressable block item");

        let handler = NavigationActionHandler::new();
        let mut view = CoreViewState::new();
        view.active_pane = ActivePane::Blocks;
        view.blocks_selected_index = Some(non_addressable_idx);
        let mut events = Vec::new();
        let mut ctx = ActionContext {
            state: &mut state,
            view: &mut view,
            events: &mut events,
        };

        handler
            .handle_action(&AppAction::ToggleSplitter, &mut ctx)
            .expect("ToggleSplitter returns Ok");

        assert!(
            ctx.state.splitters.is_empty(),
            "non-addressable toggle must not insert splitters, got {:?}",
            ctx.state.splitters
        );
        assert!(
            ctx.events.iter().any(|event| matches!(
                event,
                CoreEvent::StatusMessage(msg) if msg.contains("non-addressable")
            )),
            "expected non-addressable status message in {:?}",
            ctx.events
        );
    }

    #[test]
    fn test_perform_search_reports_match_counts_and_wrap() {
        let mut state = AppState::new();
        // 4 bytes: LDA #$01, LDA #$02 -> wait: 0xEA (NOP), 0x60 (RTS), 0xEA (NOP), 0xEA (NOP)
        state
            .load_binary(Addr(0x1000), vec![0xEA, 0x60, 0xEA, 0xEA])
            .expect("load 4-byte fixture");
        state.block_types = vec![BlockType::Code; 4];
        state.disassemble();

        let handler = NavigationActionHandler::new();
        let mut view = CoreViewState::new();
        view.active_pane = ActivePane::Disassembly;
        view.cursor_index = 0;
        view.last_search_query = "nop".to_string();

        // Forward from line 0 -> matches line 2 (2/3, not wrapped).
        let mut events = Vec::new();
        let mut ctx = ActionContext {
            state: &mut state,
            view: &mut view,
            events: &mut events,
        };
        handler
            .handle_action(&AppAction::FindNext, &mut ctx)
            .expect("FindNext 1 succeeds");
        assert_eq!(view.cursor_index, 2);
        assert!(
            events.contains(&CoreEvent::StatusMessage("Found 'nop' (2/3)".to_string())),
            "expected Found 'nop' (2/3), got: {events:?}"
        );

        // Forward from line 2 -> matches line 3 (3/3, not wrapped).
        events.clear();
        let mut ctx = ActionContext {
            state: &mut state,
            view: &mut view,
            events: &mut events,
        };
        handler
            .handle_action(&AppAction::FindNext, &mut ctx)
            .expect("FindNext 2 succeeds");
        assert_eq!(view.cursor_index, 3);
        assert!(
            events.contains(&CoreEvent::StatusMessage("Found 'nop' (3/3)".to_string())),
            "expected Found 'nop' (3/3), got: {events:?}"
        );

        // Forward from line 3 -> wraps to line 0 (1/3, wrapped).
        events.clear();
        let mut ctx = ActionContext {
            state: &mut state,
            view: &mut view,
            events: &mut events,
        };
        handler
            .handle_action(&AppAction::FindNext, &mut ctx)
            .expect("FindNext wrap succeeds");
        assert_eq!(view.cursor_index, 0);
        assert!(
            events.contains(&CoreEvent::StatusMessage(
                "Found 'nop' (1/3, wrapped)".to_string()
            )),
            "expected Found 'nop' (1/3, wrapped), got: {events:?}"
        );

        // Backward from line 0 -> wraps to line 3 (3/3, wrapped).
        events.clear();
        let mut ctx = ActionContext {
            state: &mut state,
            view: &mut view,
            events: &mut events,
        };
        handler
            .handle_action(&AppAction::FindPrevious, &mut ctx)
            .expect("FindPrevious wrap succeeds");
        assert_eq!(view.cursor_index, 3);
        assert!(
            events.contains(&CoreEvent::StatusMessage(
                "Found 'nop' (3/3, wrapped)".to_string()
            )),
            "expected Found 'nop' (3/3, wrapped), got: {events:?}"
        );
    }

    #[test]
    fn test_jump_prev_unexplored_from_code_immediately_after_undefined() {
        let mut state = AppState::new();
        state
            .load_binary(Addr(0x0800), vec![0xEA; 8])
            .expect("load fixture");
        // Bytes 0..4 are Undefined, bytes 4..8 are Code.
        state.block_types = vec![
            BlockType::Undefined,
            BlockType::Undefined,
            BlockType::Undefined,
            BlockType::Undefined,
            BlockType::Code,
            BlockType::Code,
            BlockType::Code,
            BlockType::Code,
        ];
        state.disassemble();

        let code_idx = state
            .disassembly
            .iter()
            .position(|l| l.file_offset == Some(4))
            .expect("line at offset 4 should exist");

        let handler = NavigationActionHandler::new();
        let mut view = CoreViewState::new();
        view.active_pane = ActivePane::Disassembly;
        view.cursor_index = code_idx;
        let mut events = Vec::new();
        let mut ctx = ActionContext {
            state: &mut state,
            view: &mut view,
            events: &mut events,
        };

        handler
            .handle_action(&AppAction::JumpPrevUnexplored, &mut ctx)
            .expect("JumpPrevUnexplored succeeds");
        assert_eq!(
            ctx.state.disassembly[ctx.view.cursor_index].file_offset,
            Some(0),
            "JumpPrevUnexplored from Code immediately after Undefined block must jump to start of Undefined block"
        );
    }
}
