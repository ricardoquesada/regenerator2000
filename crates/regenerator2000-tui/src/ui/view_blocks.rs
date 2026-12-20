//! Interactive Blocks View side-pane widget.
//!
//! [`BlocksView`] renders the memory blocks (split at manual splitters, scopes, and regions),
//! address region headers, and lexical scopes from [`AppState::blocks_view_items`]. It handles
//! keyboard and mouse navigation to jump the disassembly view to a selected block. It renders
//! only the visible viewport window (`[render_start, render_end)`) and uses 1-line placeholders
//! outside the viewport to preserve [`ratatui::widgets::ListState`] scroll offsets.

use crate::state::{AppState, BlockItem, BlockType, RegionKind};
use crate::ui::navigable::{self, Navigable, handle_nav_input};
use crate::ui::widget::{Widget, WidgetResult};
use crate::ui_state::{ActivePane, AppAction, UIState};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, List, ListItem};
use regenerator2000_core::disassembler::DisassemblyLineKind;

/// Returns `true` when `block_items[next_idx..]` contains a `Block` or `Scope` in the same
/// `AddressRegion` (`file_start < region_end`) that starts after `after_inclusive_end`.
#[must_use]
fn has_following_region_sibling(
    block_items: &[BlockItem],
    next_idx: usize,
    after_inclusive_end: usize,
    region_end: usize,
) -> bool {
    let Some(tail) = block_items.get(next_idx..) else {
        return false;
    };
    for item in tail {
        match item {
            BlockItem::RegionHeader(_) => return false,
            BlockItem::Block { file_start, .. } | BlockItem::Scope { file_start, .. } => {
                if *file_start >= region_end {
                    return false;
                }
                if *file_start > after_inclusive_end {
                    return true;
                }
            }
        }
    }
    false
}

/// Returns `true` when `block_items[next_idx]` is a `Block` or `Scope` still inside `scope_end`.
#[must_use]
fn has_following_scope_sibling(
    block_items: &[BlockItem],
    next_idx: usize,
    scope_end: usize,
) -> bool {
    matches!(
        block_items.get(next_idx),
        Some(BlockItem::Block { file_start, .. } | BlockItem::Scope { file_start, .. })
            if *file_start <= scope_end
    )
}

/// Active enclosing `AddressRegion` and lexical `Scope` state tracked while walking `BlocksView` items.
#[derive(Default)]
struct TreeContainerState {
    /// Exclusive `file_end` of the active `AddressRegion`.
    active_region_end: Option<usize>,
    /// Inclusive `file_end` of the active lexical `Scope`.
    active_scope_end: Option<usize>,
    /// Whether the active `Scope` has a following sibling in its enclosing `AddressRegion`.
    scope_has_following_region_sibling: bool,
}

impl TreeContainerState {
    fn enter_region(&mut self, region_end: usize) {
        self.active_region_end = Some(region_end);
        self.active_scope_end = None;
        self.scope_has_following_region_sibling = false;
    }

    fn enter_scope(
        &mut self,
        block_items: &[BlockItem],
        next_idx: usize,
        file_start: usize,
        file_end: usize,
    ) {
        if self
            .active_region_end
            .is_some_and(|region_end| file_start >= region_end)
        {
            self.active_region_end = None;
        }
        self.active_scope_end = Some(file_end);
        self.scope_has_following_region_sibling =
            self.active_region_end.is_some_and(|region_end| {
                has_following_region_sibling(block_items, next_idx, file_end, region_end)
            });
    }

    fn advance_for_block(&mut self, file_start: usize) {
        if self
            .active_region_end
            .is_some_and(|region_end| file_start >= region_end)
        {
            self.active_region_end = None;
            self.scope_has_following_region_sibling = false;
        }
        if self
            .active_scope_end
            .is_some_and(|scope_end| file_start > scope_end)
        {
            self.active_scope_end = None;
            self.scope_has_following_region_sibling = false;
        }
    }

    #[must_use]
    fn scope_rail(&self) -> Option<&'static str> {
        self.active_region_end.map(|_| {
            if self.scope_has_following_region_sibling {
                "  ├─ "
            } else {
                "  └─ "
            }
        })
    }

    #[must_use]
    fn block_rail(
        &self,
        block_items: &[BlockItem],
        next_idx: usize,
        file_end: usize,
    ) -> Option<&'static str> {
        match (self.active_region_end, self.active_scope_end) {
            (Some(_), Some(scope_end)) => {
                let has_sibling = has_following_scope_sibling(block_items, next_idx, scope_end);
                Some(
                    match (self.scope_has_following_region_sibling, has_sibling) {
                        (true, true) => "  │  ├─",
                        (true, false) => "  │  └─",
                        (false, true) => "     ├─",
                        (false, false) => "     └─",
                    },
                )
            }
            (None, Some(scope_end)) => {
                if has_following_scope_sibling(block_items, next_idx, scope_end) {
                    Some("  ├─")
                } else {
                    Some("  └─")
                }
            }
            (Some(region_end), None) => {
                if has_following_region_sibling(block_items, next_idx, file_end, region_end) {
                    Some("  ├─")
                } else {
                    Some("  └─")
                }
            }
            (None, None) => None,
        }
    }
}

/// Side-pane widget that displays memory blocks, address region headers, and lexical scopes.
pub struct BlocksView;

impl BlocksView {
    /// Selects `index` in the Blocks list and jumps the disassembly view to that block item.
    /// Returns `true` when `index` is within bounds.
    fn jump_to_block_index(app_state: &AppState, ui_state: &mut UIState, index: usize) -> bool {
        let blocks = app_state.blocks_view_items();
        let Some(block_item) = blocks.get(index) else {
            return false;
        };
        ui_state.blocks_list_state.select(Some(index));
        ui_state.blocks_selected_index = Some(index);

        let (target_addr, line_idx, non_addr_offset) = match block_item {
            BlockItem::RegionHeader(region) => {
                let addr = app_state
                    .address_map
                    .offset_to_addr(region.file_start)
                    .unwrap_or_else(|| app_state.address_map.physical_addr(region.file_start));
                let idx = app_state
                    .line_index_containing_offset(region.file_start)
                    .or_else(|| {
                        app_state.disassembly.iter().position(|line| {
                            line.kind == DisassemblyLineKind::RegionStart(region.id)
                        })
                    });
                let na_off =
                    (region.kind == RegionKind::NonAddressable).then_some(region.file_start);
                (addr, idx, na_off)
            }
            BlockItem::Block {
                start, file_start, ..
            } => {
                let idx = app_state
                    .disassembly
                    .iter()
                    .position(|line| {
                        line.file_offset == Some(*file_start)
                            && (!line.bytes.is_empty() || line.is_collapsed)
                    })
                    .or_else(|| {
                        app_state.disassembly.iter().position(|line| {
                            line.address == *start && (!line.bytes.is_empty() || line.is_collapsed)
                        })
                    });
                let na_off = app_state
                    .address_map
                    .region_at_offset(*file_start)
                    .filter(|r| r.kind == RegionKind::NonAddressable)
                    .map(|_| *file_start);
                (*start, idx, na_off)
            }
            BlockItem::Scope {
                start, file_start, ..
            } => (
                *start,
                app_state
                    .line_index_containing_offset(*file_start)
                    .or_else(|| app_state.line_index_containing_address(*start)),
                None,
            ),
        };

        navigable::jump_to_disassembly_at_line_idx(ui_state, line_idx, target_addr);
        if line_idx.is_some()
            && let Some(off) = non_addr_offset
        {
            ui_state.set_status_message(format!("Jumped to +${off:04X} [NA]"));
        }
        true
    }
}

impl Navigable for BlocksView {
    fn len(&self, app_state: &AppState) -> usize {
        app_state.blocks_view_items().len()
    }

    fn current_index(&self, _app_state: &AppState, ui_state: &UIState) -> usize {
        ui_state.blocks_list_state.selected().unwrap_or(0)
    }

    fn move_down(&self, app_state: &AppState, ui_state: &mut UIState, amount: usize) {
        let len = self.len(app_state);
        if len == 0 {
            return;
        }
        let current = self.current_index(app_state, ui_state);
        let next = (current + amount).min(len.saturating_sub(1));
        ui_state.blocks_list_state.select(Some(next));
    }

    fn move_up(&self, app_state: &AppState, ui_state: &mut UIState, amount: usize) {
        let current = self.current_index(app_state, ui_state);
        let next = current.saturating_sub(amount);
        ui_state.blocks_list_state.select(Some(next));
    }

    fn jump_to(&self, app_state: &AppState, ui_state: &mut UIState, index: usize) {
        let len = self.len(app_state);
        ui_state
            .blocks_list_state
            .select(Some(index.min(len.saturating_sub(1))));
    }

    fn item_name(&self) -> &'static str {
        "block"
    }
}

impl Widget for BlocksView {
    fn handle_mouse(
        &mut self,
        mouse: MouseEvent,
        app_state: &mut AppState,
        ui_state: &mut UIState,
    ) -> WidgetResult {
        let area = ui_state.right_pane_area;
        let inner_area = Rect {
            x: area.x + 1,
            y: area.y + 1,
            width: area.width.saturating_sub(2),
            height: area.height.saturating_sub(2),
        };

        if mouse.column < inner_area.x
            || mouse.column >= inner_area.x + inner_area.width
            || mouse.row < inner_area.y
            || mouse.row >= inner_area.y + inner_area.height
        {
            return WidgetResult::Ignored;
        }

        match mouse.kind {
            MouseEventKind::ScrollDown => {
                self.move_down(app_state, ui_state, 3);
                WidgetResult::Handled
            }
            MouseEventKind::ScrollUp => {
                self.move_up(app_state, ui_state, 3);
                WidgetResult::Handled
            }
            MouseEventKind::Down(MouseButton::Left) => {
                let index = ui_state.blocks_list_state.offset()
                    + (mouse.row.saturating_sub(inner_area.y) as usize);
                if Self::jump_to_block_index(app_state, ui_state, index) {
                    WidgetResult::Handled
                } else {
                    WidgetResult::Ignored
                }
            }
            _ => WidgetResult::Ignored,
        }
    }

    fn render(&self, f: &mut Frame, area: Rect, app_state: &AppState, ui_state: &mut UIState) {
        let is_active = ui_state.active_pane == ActivePane::Blocks;
        let border_style = if is_active {
            Style::default().fg(ui_state.theme.border_active)
        } else {
            Style::default().fg(ui_state.theme.border_inactive)
        };

        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(border_style)
            .title(" Blocks ")
            .style(
                Style::default()
                    .bg(ui_state.theme.background)
                    .fg(ui_state.theme.foreground),
            );
        let inner_area = block.inner(area);
        f.render_widget(block, area);

        // Reuse the cached `BlockItem` list from `sync_views_before_render` or fetch it from core.
        let block_items = ui_state
            .cached_blocks_items
            .take()
            .unwrap_or_else(|| app_state.blocks_view_items());
        let total_items = block_items.len();
        let visible_height = inner_area.height as usize;

        // Compute the effective scroll offset after clamping `selected` into `[offset, offset + visible_height)`.
        // Format strings only for the visible viewport and use 1-line placeholders outside it.
        let mut effective_offset = ui_state
            .blocks_list_state
            .offset()
            .min(total_items.saturating_sub(1));
        if let Some(selected) = ui_state
            .blocks_list_state
            .selected()
            .map(|s| s.min(total_items.saturating_sub(1)))
        {
            if selected < effective_offset {
                effective_offset = selected;
            } else if visible_height > 0
                && selected >= effective_offset.saturating_add(visible_height)
            {
                effective_offset = selected.saturating_add(1).saturating_sub(visible_height);
            }
        }
        let render_start = effective_offset.saturating_sub(1);
        let render_end = effective_offset
            .saturating_add(visible_height)
            .saturating_add(1)
            .min(total_items);

        // Advance container state across all items before the visibility check so visible child rows
        // keep accurate tree rails when their `Region` or `Scope` header scrolls off the top.
        let rail_style = Style::default().fg(ui_state.theme.border_inactive);
        let header_style = Style::default()
            .fg(ui_state.theme.label_def)
            .add_modifier(Modifier::BOLD);
        let mut containers = TreeContainerState::default();
        let mut items = Vec::with_capacity(total_items);

        for (idx, item) in block_items.iter().enumerate() {
            let is_visible = idx >= render_start && idx < render_end;
            match item {
                BlockItem::RegionHeader(region) => {
                    containers.enter_region(region.file_end);
                    if !is_visible {
                        items.push(ListItem::new(Line::default()));
                        continue;
                    }
                    let name_suffix = region
                        .name
                        .as_deref()
                        .filter(|name| !name.is_empty())
                        .map_or_else(String::new, |name| format!(" [{name}]"));
                    let span_str = match region.kind {
                        RegionKind::Relocated { runtime_origin } => {
                            let runtime_end =
                                runtime_origin.wrapping_add(region.len().saturating_sub(1) as u16);
                            format!("${:04X}-${:04X}", runtime_origin.0, runtime_end.0)
                        }
                        RegionKind::NonAddressable => {
                            format!(
                                "+${:04X}-+${:04X} [NA]",
                                region.file_start,
                                region.file_end.saturating_sub(1)
                            )
                        }
                    };
                    let text = format!("  Region #{}: {span_str}{name_suffix}", region.id.0);
                    items.push(ListItem::new(Line::from(Span::styled(text, header_style))));
                }
                BlockItem::Scope {
                    start,
                    end,
                    file_start,
                    file_end,
                    name,
                } => {
                    containers.enter_scope(&block_items, idx + 1, *file_start, *file_end);
                    if !is_visible {
                        items.push(ListItem::new(Line::default()));
                        continue;
                    }
                    let name_str = name.as_deref().unwrap_or("Unnamed");
                    let header = format!("Scope: ${start:04X}-${end:04X} [{name_str}]");
                    let line = match containers.scope_rail() {
                        Some(rail) => Line::from(vec![
                            Span::styled(rail, rail_style),
                            Span::styled(header, header_style),
                        ]),
                        None => Line::from(Span::styled(format!("  {header}"), header_style)),
                    };
                    items.push(ListItem::new(line));
                }
                BlockItem::Block {
                    start,
                    end,
                    file_start,
                    file_end,
                    type_,
                    collapsed,
                } => {
                    containers.advance_for_block(*file_start);
                    if !is_visible {
                        items.push(ListItem::new(Line::default()));
                        continue;
                    }
                    let color = match type_ {
                        BlockType::Code => ui_state.theme.block_code_fg,
                        BlockType::DataByte => ui_state.theme.block_data_byte_fg,
                        BlockType::DataWord => ui_state.theme.block_data_word_fg,
                        BlockType::Address => ui_state.theme.block_address_fg,
                        BlockType::PetsciiText => ui_state.theme.block_petscii_text_fg,
                        BlockType::ScreencodeText => ui_state.theme.block_screencode_text_fg,
                        BlockType::LoHiAddress => ui_state.theme.block_lohi_fg,
                        BlockType::HiLoAddress => ui_state.theme.block_hilo_fg,
                        BlockType::LoHiWord => ui_state.theme.block_lohi_fg,
                        BlockType::HiLoWord => ui_state.theme.block_hilo_fg,
                        BlockType::ExternalFile => ui_state.theme.block_external_file_fg,
                        BlockType::Undefined => ui_state.theme.block_undefined_fg,
                        _ => ui_state.theme.block_undefined_fg,
                    };

                    let collapse_char = if *collapsed { "+" } else { " " };
                    let span_text = if app_state
                        .address_map
                        .region_at_offset(*file_start)
                        .is_some_and(|region| region.kind == RegionKind::NonAddressable)
                    {
                        format!("+${file_start:04X} - +${file_end:04X} [NA]")
                    } else {
                        format!("${start:04X} - ${end:04X} [{type_}]")
                    };
                    let content_style = Style::default().fg(color);
                    let line = match containers.block_rail(&block_items, idx + 1, *file_end) {
                        Some(rail) => Line::from(vec![
                            Span::styled(rail, rail_style),
                            Span::styled(format!("{collapse_char}{span_text}"), content_style),
                        ]),
                        None => Line::from(Span::styled(
                            format!("{collapse_char} {span_text}"),
                            content_style,
                        )),
                    };
                    items.push(ListItem::new(line));
                }
            }
        }

        // Render as a stateful widget so `ui_state.blocks_list_state` updates its scroll offset in place.
        let list = List::new(items)
            .highlight_style(
                Style::default()
                    .fg(ui_state.theme.highlight_fg)
                    .bg(ui_state.theme.highlight_bg),
            )
            .highlight_symbol("> ");

        f.render_stateful_widget(list, inner_area, &mut ui_state.blocks_list_state);
    }

    fn handle_input(
        &mut self,
        key: KeyEvent,
        app_state: &mut AppState,
        ui_state: &mut UIState,
    ) -> WidgetResult {
        if let WidgetResult::Handled = handle_nav_input(self, key, app_state, ui_state) {
            return WidgetResult::Handled;
        }

        match key.code {
            // Enter (unmodified) jumps to the start address of the selected block in Disassembly.
            KeyCode::Enter if key.modifiers.is_empty() => {
                let idx = ui_state.blocks_list_state.selected().unwrap_or(0);
                Self::jump_to_block_index(app_state, ui_state, idx);
                WidgetResult::Handled
            }
            // Ctrl+k toggles collapse state on the highlighted block.
            KeyCode::Char('k') if key.modifiers == KeyModifiers::CONTROL => {
                WidgetResult::Action(AppAction::ToggleCollapsedBlock)
            }

            _ => WidgetResult::Ignored,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{Addr, Location};
    use crate::theme::Theme;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use regenerator2000_core::view_state::NavigationTarget;

    // Verify scope indentation and mouse click index math when scrolled past Scope header
    #[test]
    fn test_blocks_view_scope_indentation_when_scrolled() {
        let mut app_state = AppState::new();
        app_state
            .load_binary(Addr(0x1000), vec![0xEA; 0x200])
            .expect("loading 512-byte test binary should succeed");
        app_state.block_types = vec![BlockType::Code; 0x200];

        // Define a scope $1000..=$10FF and 30 split sub-blocks inside it
        app_state.annotations.update(Location::Offset(0), |e| {
            e.scope = Some(0xFF);
        });
        for i in 1..30u16 {
            app_state
                .splitters
                .insert(Location::Offset(usize::from(i * 4)));
        }
        // Also add a splitter outside the scope at $1120
        app_state.splitters.insert(Location::Offset(0x120));
        app_state.disassemble();

        let items = app_state.blocks_view_items();
        assert_eq!(
            items.len(),
            33,
            "expected 1 scope + 30 scoped blocks + 2 unscoped blocks"
        );

        let mut ui_state = UIState::new(Theme::default());
        ui_state.active_pane = ActivePane::Blocks;
        // Select an item deep inside the scope so that the Scope header at index 0 is scrolled off-screen
        ui_state.blocks_list_state.select(Some(20));

        let area = Rect::new(0, 0, 50, 10);
        ui_state.right_pane_area = area;
        let backend = TestBackend::new(50, 10);
        let mut terminal = Terminal::new(backend).expect("creating test terminal should succeed");

        let mut view = BlocksView;
        terminal
            .draw(|f| {
                view.render(f, area, &app_state, &mut ui_state);
            })
            .expect("drawing BlocksView inside scope should succeed");

        // Scope header at index 0 must be scrolled off the top of the 8-row inner viewport
        assert!(
            ui_state.blocks_list_state.offset() > 0,
            "Expected list offset > 0 when index 20 is selected in height-10 viewport"
        );

        let buffer = terminal.backend().buffer();
        for y in 1..9 {
            let line_str: String = (1..49)
                .map(|x| {
                    buffer
                        .cell((x, y))
                        .map_or(String::new(), |c| c.symbol().to_string())
                })
                .collect();
            // Every visible row inside $1000..=$10FF keeps its tree rail (`  ├─ $` or `  └─ $`)
            // even when the `Scope` header has scrolled above the viewport.
            assert!(
                line_str.contains("  ├─ $") || line_str.contains("  └─ $"),
                "Expected scoped tree rail in visible scrolled row {y}, got: '{line_str}'"
            );
        }

        // Verify mouse click math selects the exact clicked block in the scrolled list
        let offset_before_click = ui_state.blocks_list_state.offset();
        let click_row = 3u16; // inner_area.y is 1, so row 3 is offset + 2
        let expected_index = offset_before_click + (click_row - 1) as usize;
        let mouse_event = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 5,
            row: click_row,
            modifiers: KeyModifiers::empty(),
        };
        let res = view.handle_mouse(mouse_event, &mut app_state, &mut ui_state);
        assert_eq!(res, WidgetResult::Handled);
        assert_eq!(ui_state.blocks_list_state.selected(), Some(expected_index));
        assert_eq!(ui_state.blocks_selected_index, Some(expected_index));
        assert_eq!(
            ui_state.navigation_history.last(),
            Some(&(ActivePane::Blocks, NavigationTarget::Index(expected_index)))
        );

        // Now scroll to the very end (outside the scope, $1100+) and verify no scope indentation
        let last_idx = items.len() - 1;
        ui_state.blocks_list_state.select(Some(last_idx));
        terminal
            .draw(|f| {
                view.render(f, area, &app_state, &mut ui_state);
            })
            .expect("drawing BlocksView at bottom of list should succeed");

        let buffer_end = terminal.backend().buffer();
        let bottom_row: String = (1..49)
            .map(|x| {
                buffer_end
                    .cell((x, 8))
                    .map_or(String::new(), |c| c.symbol().to_string())
            })
            .collect();
        assert!(
            bottom_row.starts_with(">   $1120"),
            "Expected unindented block after scope end ($1100+), got: '{bottom_row}'"
        );
    }

    // Verify BlocksView::handle_input for Enter, Ctrl+k, and unhandled keys
    #[test]
    fn test_blocks_view_handle_input_unhandled_and_handled_keys() {
        let mut app_state = AppState::new();
        app_state
            .load_binary(Addr(0x1000), vec![0xEA; 16])
            .expect("loading 16-byte test binary should succeed");
        app_state.block_types = vec![BlockType::Code; 16];
        app_state.annotations.update(Location::Offset(0), |e| {
            e.scope = Some(7);
        });
        app_state.splitters.insert(Location::Offset(8));
        app_state.disassemble();

        let mut ui_state = UIState::new(Theme::default());
        ui_state.active_pane = ActivePane::Blocks;
        let mut view = BlocksView;

        // 1. Unhandled keys return WidgetResult::Ignored without mutating state
        ui_state.blocks_list_state.select(Some(1));
        for key in [
            KeyEvent::new(KeyCode::F(1), KeyModifiers::empty()),
            KeyEvent::new(KeyCode::Char('?'), KeyModifiers::empty()),
            KeyEvent::new(KeyCode::Char('2'), KeyModifiers::ALT),
        ] {
            let result = view.handle_input(key, &mut app_state, &mut ui_state);
            assert_eq!(result, WidgetResult::Ignored);
            assert_eq!(ui_state.blocks_list_state.selected(), Some(1));
        }

        // 2. Ctrl+k returns WidgetResult::Action(AppAction::ToggleCollapsedBlock)
        let ctrl_k = KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL);
        assert_eq!(
            view.handle_input(ctrl_k, &mut app_state, &mut ui_state),
            WidgetResult::Action(AppAction::ToggleCollapsedBlock)
        );

        // 3. Enter jumps to selected Scope (idx 0), Block (idx 1), and split Block (idx 2)
        let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::empty());
        for idx in 0..3 {
            ui_state.blocks_list_state.select(Some(idx));
            ui_state.active_pane = ActivePane::Blocks;
            let res = view.handle_input(enter, &mut app_state, &mut ui_state);
            assert_eq!(res, WidgetResult::Handled);
            assert_eq!(ui_state.active_pane, ActivePane::Disassembly);
        }
    }

    #[test]
    fn test_blocks_view_jumps_to_exact_overlay_by_file_offset() {
        use regenerator2000_core::state::{AddressRegion, RegionId};

        let mut app_state = AppState::new();
        app_state
            .load_binary(Addr(0x0800), vec![0xEA; 16])
            .expect("load 16-byte fixture");
        app_state.block_types = vec![BlockType::Code; 16];
        for (id, start, end) in [(1, 4, 8), (2, 8, 12)] {
            app_state
                .create_add_region_command(AddressRegion {
                    id: RegionId(id),
                    file_start: start,
                    file_end: end,
                    kind: RegionKind::Relocated {
                        runtime_origin: Addr(0x0334),
                    },
                    name: Some(format!("ovl{id}")),
                    pre_label: None,
                    disallow_inward: false,
                    disallow_outward: false,
                })
                .expect("add overlay")
                .apply(&mut app_state);
        }
        app_state.disassemble();

        let items = app_state.blocks_view_items();
        let r2_header_idx = items
            .iter()
            .position(|it| matches!(it, BlockItem::RegionHeader(r) if r.id == RegionId(2)))
            .expect("RegionHeader(R2)");
        let r2_block_idx = items
            .iter()
            .position(|it| matches!(it, BlockItem::Block { file_start: 8, .. }))
            .expect("R2 Block at file_start 8");

        let mut ui_state = UIState::new(Theme::default());
        let mut view = BlocksView;
        let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::empty());

        for idx in [r2_header_idx, r2_block_idx] {
            ui_state.blocks_list_state.select(Some(idx));
            ui_state.active_pane = ActivePane::Blocks;
            let res = view.handle_input(enter, &mut app_state, &mut ui_state);
            assert_eq!(res, WidgetResult::Handled);
            assert_eq!(ui_state.active_pane, ActivePane::Disassembly);
            assert_eq!(
                app_state.disassembly[ui_state.cursor_index].file_offset,
                Some(8),
                "BlocksView index {idx} must jump to R2 offset 8, not R1 offset 4"
            );
            assert_eq!(
                app_state.disassembly[ui_state.cursor_index].region_id,
                Some(RegionId(2))
            );
        }
    }

    #[test]
    fn test_blocks_view_renders_and_jumps_non_addressable_blocks_with_file_offsets() {
        use crate::state::{AddressRegion, RegionId};

        let mut app_state = AppState::new();
        app_state
            .load_binary(Addr(0x0800), vec![0xEA; 8])
            .expect("load fixture");
        app_state.block_types = vec![BlockType::DataByte; 8];
        app_state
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
            .apply(&mut app_state);
        app_state.disassemble();

        let items = app_state.blocks_view_items();
        let na_block_idx = items
            .iter()
            .position(|it| matches!(it, BlockItem::Block { file_start: 4, .. }))
            .expect("NA block item");

        let mut ui_state = UIState::new(Theme::default());
        ui_state.blocks_list_state.select(Some(na_block_idx));
        let view = BlocksView;
        let mut terminal = Terminal::new(TestBackend::new(60, 10)).expect("terminal");
        terminal
            .draw(|f| view.render(f, Rect::new(0, 0, 60, 10), &app_state, &mut ui_state))
            .expect("draw blocks view");
        let buf = terminal.backend().buffer();
        let mut screen = String::new();
        for y in 0..10 {
            for x in 0..60 {
                screen.push_str(buf[(x, y)].symbol());
            }
            screen.push('\n');
        }
        assert!(
            screen.contains("+$0004 - +$0007 [NA]"),
            "BlocksView must render file offsets + [NA] for NonAddressable blocks:\n{screen}"
        );

        let mut mut_view = BlocksView;
        let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::empty());
        let res = mut_view.handle_input(enter, &mut app_state, &mut ui_state);
        assert_eq!(res, WidgetResult::Handled);
        assert_eq!(ui_state.status_bar.message, "Jumped to +$0004 [NA]");
    }

    #[test]
    fn test_blocks_view_renders_region_and_scope_tree_rails() {
        use crate::state::{AddressRegion, Label, LabelKind, LabelType, RegionId};

        let mut app_state = AppState::new();
        app_state
            .load_binary(Addr(0x1000), vec![0xEA; 32])
            .expect("load 32-byte fixture");
        app_state.block_types = vec![BlockType::Code; 32];

        // Unnamed Region #1 at offsets 0..16 relocated to $0340..$034F:
        // - Scope at 0..=7 ("mid_scope") split at offset 4 into two blocks
        // - Trailing block at 8..=15 (collapsed)
        app_state
            .create_add_region_command(AddressRegion {
                id: RegionId(1),
                file_start: 0,
                file_end: 16,
                kind: RegionKind::Relocated {
                    runtime_origin: Addr(0x0340),
                },
                name: None,
                pre_label: None,
                disallow_inward: false,
                disallow_outward: false,
            })
            .expect("adding Region #1 should succeed")
            .apply(&mut app_state);
        app_state
            .annotations
            .update(Location::Offset(0), |entry| entry.scope = Some(7));
        app_state.labels.insert(
            Location::Offset(0),
            vec![Label {
                name: "mid_scope".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::UserDefined,
            }],
        );
        app_state.splitters.insert(Location::Offset(4));
        app_state.collapsed_blocks.push((8, 15));

        // Named Region #2 at offsets 16..24 relocated to $0400..$0407 whose Scope covers the end:
        // - Scope at 16..=23 ("end_scope") split at offset 20 into two blocks
        app_state
            .create_add_region_command(AddressRegion {
                id: RegionId(2),
                file_start: 16,
                file_end: 24,
                kind: RegionKind::Relocated {
                    runtime_origin: Addr(0x0400),
                },
                name: Some("tail".to_string()),
                pre_label: None,
                disallow_inward: false,
                disallow_outward: false,
            })
            .expect("adding Region #2 should succeed")
            .apply(&mut app_state);
        app_state
            .annotations
            .update(Location::Offset(16), |entry| entry.scope = Some(23));
        app_state.labels.insert(
            Location::Offset(16),
            vec![Label {
                name: "end_scope".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::UserDefined,
            }],
        );
        app_state.splitters.insert(Location::Offset(20));
        // Offsets 24..32 remain a top-level Base Space block ($1018-$101F).
        app_state.disassemble();

        let mut ui_state = UIState::new(Theme::default());
        ui_state.blocks_list_state.select(Some(0));
        let view = BlocksView;
        let area = Rect::new(0, 0, 56, 13);
        let mut terminal =
            Terminal::new(TestBackend::new(56, 13)).expect("creating test terminal should succeed");
        terminal
            .draw(|f| view.render(f, area, &app_state, &mut ui_state))
            .expect("drawing BlocksView should succeed");

        let buffer = terminal.backend().buffer();
        let rows: Vec<String> = (1..12)
            .map(|y| {
                (1..55)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect();

        assert_eq!(
            rows,
            vec![
                ">   Region #1: $0340-$034F",
                "    ├─ Scope: $0340-$0347 [mid_scope]",
                "    │  ├─ $0340 - $0343 [Code]",
                "    │  └─ $0344 - $0347 [Code]",
                "    └─+$0348 - $034F [Code]",
                "    Region #2: $0400-$0407 [tail]",
                "    └─ Scope: $0400-$0407 [end_scope]",
                "       ├─ $0400 - $0403 [Code]",
                "       └─ $0404 - $0407 [Code]",
                "    $1018 - $101F [Code]",
                "",
            ],
            "BlocksView must render aligned region/scope headers and unified tree rails"
        );
    }
}
