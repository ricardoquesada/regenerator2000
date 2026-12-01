//! Interactive Blocks View side-pane widget.
//!
//! [`BlocksView`] renders the memory blocks, manual splitters, and lexical scopes from
//! [`AppState::blocks_view_items`]. It handles keyboard and mouse navigation to jump the
//! disassembly view to a selected block. It renders only the visible viewport window
//! (`[render_start, render_end)`) and uses 1-line placeholders outside the viewport to preserve
//! [`ratatui::widgets::ListState`] scroll offsets.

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

/// Side-pane widget that displays memory blocks, manual splitters, and lexical scopes.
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
            BlockItem::Splitter { addr, location } => {
                let idx = app_state
                    .disassembly
                    .iter()
                    .position(|line| {
                        line.is_splitter()
                            && location
                                .offset()
                                .map_or(line.address == *addr, |off| line.file_offset == Some(off))
                    })
                    .or_else(|| {
                        app_state
                            .disassembly
                            .iter()
                            .position(|line| line.address == *addr && line.is_splitter())
                    });
                let na_off = location.offset().filter(|&off| {
                    app_state
                        .address_map
                        .region_at_offset(off)
                        .is_some_and(|r| r.kind == RegionKind::NonAddressable)
                });
                (*addr, idx, na_off)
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

    fn move_up(&self, _app_state: &AppState, ui_state: &mut UIState, amount: usize) {
        let current = self.current_index(_app_state, ui_state);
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

        // Update `current_scope_end_offset` across all items before the visibility check.
        // Visible `Block` and `Splitter` rows keep 2-space indentation when their `Scope` header scrolls off screen.
        let mut current_scope_end_offset: Option<usize> = None;
        let items: Vec<ListItem> = block_items
            .iter()
            .enumerate()
            .map(|(idx, item)| {
                let is_visible = idx >= render_start && idx < render_end;
                match item {
                    BlockItem::RegionHeader(region) => {
                        current_scope_end_offset = None;
                        if !is_visible {
                            return ListItem::new(Line::default());
                        }
                        let name_str = region.name.as_deref().unwrap_or("Region");
                        let span_str = match region.kind {
                            RegionKind::Relocated { runtime_origin } => {
                                let runtime_end = runtime_origin
                                    .wrapping_add(region.len().saturating_sub(1) as u16);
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
                        let text = format!(" Region #{}: {span_str} [{name_str}]", region.id.0);
                        ListItem::new(Line::from(Span::styled(
                            text,
                            Style::default()
                                .fg(ui_state.theme.label_def)
                                .add_modifier(Modifier::BOLD),
                        )))
                    }
                    BlockItem::Scope {
                        start,
                        end,
                        file_end,
                        name,
                        ..
                    } => {
                        current_scope_end_offset = Some(*file_end);
                        if !is_visible {
                            return ListItem::new(Line::default());
                        }
                        let name_str = name.as_deref().unwrap_or("Unnamed");
                        let text = format!(" Scope: ${start:04X} - ${end:04X} [{name_str}]");
                        ListItem::new(Line::from(Span::styled(
                            text,
                            Style::default()
                                .fg(ui_state.theme.label_def)
                                .add_modifier(Modifier::BOLD),
                        )))
                    }
                    BlockItem::Block {
                        start,
                        end,
                        file_start,
                        file_end,
                        type_,
                        collapsed,
                        ..
                    } => {
                        if let Some(scope_end) = current_scope_end_offset
                            && *file_start > scope_end
                        {
                            current_scope_end_offset = None;
                        }
                        if !is_visible {
                            return ListItem::new(Line::default());
                        }
                        let indent = if current_scope_end_offset.is_some() {
                            "  "
                        } else {
                            ""
                        };
                        let start_addr = *start;
                        let end_addr = *end;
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
                        };

                        let collapse_char = if *collapsed { "+" } else { " " };
                        let span_text = if app_state
                            .address_map
                            .region_at_offset(*file_start)
                            .is_some_and(|r| r.kind == RegionKind::NonAddressable)
                        {
                            format!("+${file_start:04X} - +${file_end:04X} [NA]")
                        } else {
                            format!("${start_addr:04X} - ${end_addr:04X} [{type_}]")
                        };
                        let text = format!("{indent}{collapse_char} {span_text}");
                        ListItem::new(Line::from(Span::styled(text, Style::default().fg(color))))
                    }
                    BlockItem::Splitter { addr, location } => {
                        if let Some(scope_end) = current_scope_end_offset
                            && location.offset().is_some_and(|off| off > scope_end)
                        {
                            current_scope_end_offset = None;
                        }
                        if !is_visible {
                            return ListItem::new(Line::default());
                        }
                        let indent = if current_scope_end_offset.is_some() {
                            "  "
                        } else {
                            ""
                        };
                        let addr_text = if let Some(off) = location.offset().filter(|&off| {
                            app_state
                                .address_map
                                .region_at_offset(off)
                                .is_some_and(|r| r.kind == RegionKind::NonAddressable)
                        }) {
                            format!("+${off:04X}")
                        } else {
                            format!("${addr:04X}")
                        };
                        let text = format!("{indent}  {addr_text} -----------------");
                        ListItem::new(Line::from(Span::styled(
                            text,
                            Style::default().fg(ui_state.theme.block_splitter_fg),
                        )))
                    }
                }
            })
            .collect();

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
        assert!(items.len() > 60);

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
            // Every visible row inside $1000..=$10FF has highlight prefix ("> " or "  ")
            // followed by the 2-space scope indentation ("  ") before collapse char / splitter
            assert!(
                line_str.contains("   $") || line_str.contains(">    $"),
                "Expected scoped indentation in visible scrolled row {y}, got: '{line_str}'"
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

        // 3. Enter jumps to selected Scope (idx 0), Block (idx 1), and Splitter (idx 2)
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
}
