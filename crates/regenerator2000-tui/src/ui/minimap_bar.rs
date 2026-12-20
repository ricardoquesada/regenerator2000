//! Horizontal 1-row memory-map overview widget displaying block types and cursor position.

use crate::state::{AppState, BlockType, Location, RegionKind};
use crate::ui::navigable;
use crate::ui::widget::{Widget, WidgetResult};
use crate::ui_state::UIState;
use crossterm::event::{KeyEvent, MouseButton, MouseEvent, MouseEventKind};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use regenerator2000_core::disassembler::DisassemblyLineKind;

/// Compact horizontal bar showing a color-coded overview of memory [`BlockType`] regions.
pub struct MinimapBar;

impl Widget for MinimapBar {
    fn render(&self, f: &mut Frame, area: Rect, app_state: &AppState, ui_state: &mut UIState) {
        if app_state.block_types.is_empty() || area.width == 0 {
            return;
        }

        let total_bytes = app_state.block_types.len();
        let width = area.width as usize;
        let render_width = width.min(total_bytes);
        if render_width == 0 {
            return;
        }

        let cursor_offset: Option<usize> = app_state
            .disassembly
            .get(ui_state.cursor_index)
            .and_then(|l| {
                app_state.line_offset(l).or_else(|| {
                    l.region_id
                        .and_then(|rid| app_state.address_map.region_by_id(rid))
                        .map(|reg| {
                            if matches!(l.kind, DisassemblyLineKind::RegionEnd(_)) {
                                reg.file_end.saturating_sub(1)
                            } else {
                                reg.file_start
                            }
                        })
                })
            });
        let clamped_cursor_offset = cursor_offset.map(|off| off.min(total_bytes.saturating_sub(1)));
        let cursor_x = clamped_cursor_offset.map(|off| (off * render_width) / total_bytes);

        let regions = app_state.address_map.regions();
        let mut region_idx = 0usize;
        let mut spans = Vec::with_capacity(render_width);

        for x in 0..render_width {
            let start = (x * total_bytes) / render_width;
            let end = (((x + 1) * total_bytes) / render_width)
                .max(start + 1)
                .min(total_bytes);

            // Pick the first non-undefined block type in the chunk, or the start byte's type.
            let block_type = app_state.block_types[start..end]
                .iter()
                .find(|&&b| b != BlockType::Undefined)
                .copied()
                .unwrap_or(app_state.block_types[start]);

            // Map block type to color foreground.
            let fg_color = match block_type {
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

            while region_idx < regions.len() && regions[region_idx].file_end <= start {
                region_idx += 1;
            }
            let region_kind = regions
                .get(region_idx)
                .filter(|r| r.file_start < end)
                .map(|r| r.kind);

            let is_cursor =
                cursor_x == Some(x) && cursor_offset.is_some_and(|off| off < total_bytes);

            let span = if is_cursor {
                let chunk_len = (end - start).max(1);
                let local_offset = clamped_cursor_offset.unwrap_or(0).saturating_sub(start);
                let segment = (local_offset * 3) / chunk_len;
                let tick_char = match segment {
                    0 => "▏",
                    1 => "│",
                    2 => "▕",
                    _ => "│",
                };

                Span::styled(
                    tick_char,
                    Style::default()
                        .fg(ui_state.theme.minimap_cursor_fg)
                        .bg(fg_color),
                )
            } else {
                match region_kind {
                    Some(RegionKind::Relocated { .. }) => {
                        Span::styled("▓", Style::default().fg(fg_color))
                    }
                    Some(RegionKind::NonAddressable) => Span::styled(
                        "░",
                        Style::default().fg(fg_color).add_modifier(Modifier::DIM),
                    ),
                    None => Span::styled("█", Style::default().fg(fg_color)),
                }
            };

            spans.push(span);
        }

        let paragraph = Paragraph::new(Line::from(spans));
        f.render_widget(paragraph, area);
    }

    fn handle_input(
        &mut self,
        _key: KeyEvent,
        _app_state: &mut AppState,
        _ui_state: &mut UIState,
    ) -> WidgetResult {
        WidgetResult::Ignored
    }

    fn handle_mouse(
        &mut self,
        mouse: MouseEvent,
        app_state: &mut AppState,
        ui_state: &mut UIState,
    ) -> WidgetResult {
        if mouse.kind != MouseEventKind::Down(MouseButton::Left) {
            return WidgetResult::Ignored;
        }

        if app_state.block_types.is_empty() || ui_state.minimap_area.width == 0 {
            return WidgetResult::Ignored;
        }

        let total_bytes = app_state.block_types.len();
        let width = ui_state.minimap_area.width as usize;
        let render_width = width.min(total_bytes);
        if render_width == 0 {
            return WidgetResult::Ignored;
        }

        let rel_x = (mouse.column.saturating_sub(ui_state.minimap_area.x)) as usize;
        if rel_x >= render_width {
            return WidgetResult::Ignored;
        }

        let byte_offset = (rel_x * total_bytes) / render_width;
        navigable::jump_to_disassembly_at_location(
            app_state,
            ui_state,
            Location::Offset(byte_offset),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Addr;
    use crate::theme::Theme;
    use crossterm::event::KeyModifiers;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Cell;

    #[test]
    fn test_minimap_239_bytes_in_120_columns_covers_all_bytes_and_renders_last_cursor() {
        let mut app_state = AppState::new();
        app_state.set_origin(Addr(0x0801));
        app_state.raw_data = vec![0xEA; 239];
        app_state.block_types = vec![BlockType::Undefined; 239];
        // Mark the very last byte (index 238) as Code to verify that column 119 covers byte 238.
        app_state.block_types[238] = BlockType::Code;
        app_state.disassemble();

        let mut ui_state = UIState::new(Theme::default());
        ui_state.cursor_index = app_state.disassembly.len() - 1;

        let area = Rect::new(0, 0, 120, 1);
        ui_state.minimap_area = area;
        let backend = TestBackend::new(120, 1);
        let mut terminal = Terminal::new(backend).expect("creating test terminal should succeed");

        let bar = MinimapBar;
        terminal
            .draw(|f| {
                bar.render(f, area, &app_state, &mut ui_state);
            })
            .expect("drawing MinimapBar should succeed");

        let buffer = terminal.backend().buffer();
        let last_cell = buffer
            .cell((119, 0))
            .expect("cell (119, 0) should exist in 120-column buffer");
        assert!(
            matches!(last_cell.symbol(), "▏" | "│" | "▕"),
            "Expected cursor tick at last column 119 for byte 238, got '{}'",
            last_cell.symbol()
        );
        assert_eq!(
            last_cell.bg, ui_state.theme.block_code_fg,
            "Expected last column 119 to reflect Code block at byte 238"
        );
    }

    #[test]
    fn test_minimap_click_jumps_and_records_navigation_history() {
        let mut app_state = AppState::new();
        app_state.set_origin(Addr(0x1000));
        // 239 bytes of 3-byte JMP $1000 instructions so clicking lands inside multi-byte instructions.
        let mut raw = Vec::with_capacity(239);
        while raw.len() + 3 <= 239 {
            raw.extend_from_slice(&[0x4C, 0x00, 0x10]);
        }
        while raw.len() < 239 {
            raw.push(0xEA);
        }
        app_state.raw_data = raw;
        app_state.block_types = vec![BlockType::Code; 239];
        app_state.disassemble();

        let mut ui_state = UIState::new(Theme::default());
        ui_state.minimap_area = Rect::new(0, 0, 120, 1);
        ui_state.cursor_index = 0;

        let mut bar = MinimapBar;
        let mouse = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 60,
            row: 0,
            modifiers: KeyModifiers::empty(),
        };
        let res = bar.handle_mouse(mouse, &mut app_state, &mut ui_state);
        assert_eq!(res, WidgetResult::Handled);
        assert_eq!(ui_state.core.navigation_history.len(), 1);
        assert!(ui_state.cursor_index > 0);
    }

    #[test]
    fn test_minimap_sub_cell_tick_segments_and_empty_guards() {
        let mut app_state = AppState::new();
        app_state.set_origin(Addr(0x1000));
        // 30 bytes rendered into 10 columns -> each column covers 3 bytes (chunk_len = 3),
        // so offsets 0, 1, 2 in column 0 map to segments 0 ('▏'), 1 ('│'), 2 ('▕').
        app_state.raw_data = vec![0xEA; 30];
        app_state.block_types = vec![BlockType::Code; 30];
        app_state.disassemble();

        let mut ui_state = UIState::new(Theme::default());
        let area = Rect::new(0, 0, 10, 1);
        let backend = TestBackend::new(10, 1);
        let mut terminal = Terminal::new(backend).expect("creating test terminal should succeed");
        let bar = MinimapBar;

        for (cursor_idx, expected_tick) in [(0, "▏"), (1, "│"), (2, "▕")] {
            ui_state.cursor_index = cursor_idx;
            terminal
                .draw(|f| {
                    bar.render(f, area, &app_state, &mut ui_state);
                })
                .expect("drawing MinimapBar tick segment should succeed");
            let cell = terminal
                .backend()
                .buffer()
                .cell((0, 0))
                .expect("cell (0, 0) should exist in 10-column buffer");
            assert_eq!(cell.symbol(), expected_tick);
        }

        // Empty block_types or zero-width area does not panic and ignores mouse clicks.
        let empty_state = AppState::new();
        terminal
            .draw(|f| {
                bar.render(f, area, &empty_state, &mut ui_state);
                bar.render(f, Rect::new(0, 0, 0, 1), &app_state, &mut ui_state);
            })
            .expect("drawing MinimapBar with empty or zero-width state should succeed");
    }

    #[test]
    fn test_minimap_renders_region_markers_and_clicks_by_file_offset() {
        use regenerator2000_core::state::{AddressRegion, RegionId};

        let mut app_state = AppState::new();
        app_state
            .load_binary(Addr(0x0800), vec![0xEA; 64])
            .expect("load 64-byte fixture");
        app_state.block_types = vec![BlockType::Code; 64];
        // R1: [16, 32) @ $0334; R2: [32, 48) @ $0334; R3: [48, 64) NonAddressable.
        for (id, start, end, kind) in [
            (
                1,
                16,
                32,
                RegionKind::Relocated {
                    runtime_origin: Addr(0x0334),
                },
            ),
            (
                2,
                32,
                48,
                RegionKind::Relocated {
                    runtime_origin: Addr(0x0334),
                },
            ),
            (3, 48, 64, RegionKind::NonAddressable),
        ] {
            app_state
                .create_add_region_command(AddressRegion {
                    id: RegionId(id),
                    file_start: start,
                    file_end: end,
                    kind,
                    name: None,
                    pre_label: None,
                    disallow_inward: false,
                    disallow_outward: false,
                })
                .expect("add region")
                .apply(&mut app_state);
        }
        app_state.disassemble();

        let mut ui_state = UIState::new(Theme::default());
        ui_state.cursor_index = app_state
            .line_index_containing_offset(32)
            .expect("R2 start line");
        let area = Rect::new(0, 0, 64, 1);
        ui_state.minimap_area = area;

        let mut bar = MinimapBar;
        let mut terminal = Terminal::new(TestBackend::new(64, 1)).expect("create 64x1 terminal");
        terminal
            .draw(|f| bar.render(f, area, &app_state, &mut ui_state))
            .expect("draw minimap");
        let buf = terminal.backend().buffer();
        let row: String = (0..64)
            .map(|x| buf.cell((x, 0)).map_or("", Cell::symbol))
            .collect();
        assert!(row.contains('▓'), "expected relocated marker in '{row}'");
        assert!(
            row.contains('░'),
            "expected non-addressable marker in '{row}'"
        );
        assert!(
            matches!(buf.cell((32, 0)).map(Cell::symbol), Some("▏" | "│" | "▕")),
            "expected cursor tick at R2 file offset column 32, got row: '{row}'"
        );

        // Clicking column 40 (offset 40 inside R2) must jump inside R2 (32..48), never R1.
        let res = bar.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: 40,
                row: 0,
                modifiers: KeyModifiers::empty(),
            },
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(res, WidgetResult::Handled);
        assert_eq!(
            app_state.disassembly[ui_state.cursor_index].file_offset,
            Some(40)
        );
        assert_eq!(
            app_state.disassembly[ui_state.cursor_index].region_id,
            Some(RegionId(2))
        );

        // Moving cursor onto R2's RegionStart banner must keep the tick at R2 (col 32), not snap to col 0.
        ui_state.cursor_index = app_state
            .disassembly
            .iter()
            .position(|l| {
                matches!(
                    l.kind,
                    DisassemblyLineKind::RegionStart(rid)
                        if rid == RegionId(2)
                )
            })
            .expect("R2 RegionStart banner");
        terminal
            .draw(|f| bar.render(f, area, &app_state, &mut ui_state))
            .expect("draw minimap on R2 banner");
        let banner_buf = terminal.backend().buffer();
        assert!(
            matches!(
                banner_buf.cell((32, 0)).map(Cell::symbol),
                Some("▏" | "│" | "▕")
            ),
            "expected cursor tick at col 32 on R2 banner"
        );
        assert!(
            !matches!(
                banner_buf.cell((0, 0)).map(Cell::symbol),
                Some("▏" | "│" | "▕")
            ),
            "col 0 must not flash cursor tick on R2 banner"
        );
    }
}
