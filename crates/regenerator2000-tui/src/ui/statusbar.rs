//! Single-row status bar widget showing transient messages or search input and cursor context.

use crate::state::{Addr, AddressRegion, AppState, RegionKind};
use crate::ui::widget::{self, Widget, WidgetResult};
use crate::ui_state::{ActivePane, UIState};
use crossterm::event::KeyEvent;
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use regenerator2000_core::disassembler::DisassemblyLineKind;
use regenerator2000_core::navigation::AlignedGridRange;

/// Formats a compact status-bar tag for an explicit [`AddressRegion`].
#[must_use]
fn format_region_tag(region: &AddressRegion) -> String {
    match region.kind {
        RegionKind::Relocated { .. } => match region.name.as_deref() {
            Some(name) => format!("R{}: {name}", region.id.0),
            None => format!("R{}", region.id.0),
        },
        RegionKind::NonAddressable => match region.name.as_deref() {
            Some(name) => format!("NA/R{}: {name}", region.id.0),
            None => "NA".to_string(),
        },
    }
}

/// Persistent status bar message buffer rendered on the left side of [`StatusBar`].
#[derive(Debug, Clone)]
pub struct StatusBarState {
    /// Current status message shown when incremental search is inactive.
    pub message: String,
}

impl Default for StatusBarState {
    fn default() -> Self {
        Self {
            message: "Ready".to_string(),
        }
    }
}

impl StatusBarState {
    /// Creates a [`StatusBarState`] initialized to `"Ready"`.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Replaces the displayed status bar message.
    pub fn set_message<S: Into<String>>(&mut self, message: S) {
        self.message = message.into();
    }
}

/// Bottom status bar widget splitting status feedback on the left from active pane telemetry on the right.
pub struct StatusBar;

impl Widget for StatusBar {
    fn render(&self, f: &mut Frame, area: Rect, app_state: &AppState, ui_state: &mut UIState) {
        // Right: Info (computed first so we can size the right pane to fit without clipping)
        let current_line = app_state.disassembly.get(ui_state.cursor_index);
        let cursor_addr = current_line.map_or(Addr(0), |l| l.address);
        let cursor_offset = current_line.and_then(|l| app_state.line_offset(l));

        let (block_info, cursor_text) = if let Some(off) = cursor_offset
            && off < app_state.block_types.len()
        {
            let block_type = app_state.block_types[off];
            let block_str = if let Some(span) = app_state.block_range_at_offset(off) {
                match (
                    app_state.address_map.offset_to_addr(span.start),
                    app_state.address_map.offset_to_addr(span.end),
                ) {
                    (Some(s_addr), Some(e_addr)) => {
                        format!(
                            "{} | {}: ${:04X}-${:04X} | ",
                            app_state.settings.assembler, block_type, s_addr, e_addr
                        )
                    }
                    _ => format!(
                        "{} | {}: +${:04X}-+${:04X} | ",
                        app_state.settings.assembler, block_type, span.start, span.end
                    ),
                }
            } else {
                format!("{} | {}: ??? | ", app_state.settings.assembler, block_type)
            };

            let cur_str = match app_state.address_map.region_at_offset(off) {
                Some(region) => {
                    let tag = format_region_tag(region);
                    match region.kind {
                        RegionKind::Relocated { .. } => {
                            let phys = app_state.address_map.physical_addr(off);
                            format!(
                                "Addr: ${:04X} (File: +${off:04X} / ${:04X}) [{tag}]",
                                cursor_addr.0, phys.0
                            )
                        }
                        RegionKind::NonAddressable => {
                            format!("Non-Addressable (File: +${off:04X}) [{tag}]")
                        }
                    }
                }
                None => format!("Cursor: ${cursor_addr:04X}"),
            };
            (block_str, cur_str)
        } else if let Some(region) = current_line
            .and_then(|l| l.region_id)
            .and_then(|rid| app_state.address_map.region_by_id(rid))
        {
            let banner_off = if current_line
                .is_some_and(|l| matches!(l.kind, DisassemblyLineKind::RegionEnd(_)))
            {
                region.file_end.saturating_sub(1)
            } else {
                region.file_start
            };
            let tag = format_region_tag(region);
            let cur_str = match region.kind {
                RegionKind::NonAddressable => {
                    format!("Non-Addressable (File: +${banner_off:04X}) [{tag}]")
                }
                RegionKind::Relocated { .. } => {
                    let phys = app_state.address_map.physical_addr(banner_off);
                    format!(
                        "Addr: ${:04X} (File: +${banner_off:04X} / ${:04X}) [{tag}]",
                        cursor_addr.0, phys.0
                    )
                }
            };
            (format!("{} | ", app_state.settings.assembler), cur_str)
        } else if current_line.is_some_and(|l| app_state.is_line_non_addressable(l)) {
            (
                format!("{} | ", app_state.settings.assembler),
                "Non-Addressable [NA]".to_string(),
            )
        } else {
            (
                format!("{} | ", app_state.settings.assembler),
                format!("Cursor: ${cursor_addr:04X}"),
            )
        };

        let raw_file_name = app_state
            .file_path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy())
            .unwrap_or_default();
        let file_name = widget::sanitize_terminal_text(&raw_file_name);
        let dirty_marker = if app_state.is_dirty() { "*" } else { "" };

        // Read only the active pane's selection anchor so unsynced Disassembly selections do not
        // leak into companion status counts.
        let selection_count = match ui_state.active_pane {
            ActivePane::HexDump => ui_state.hex_selection_start.map(|start_row| {
                let stride = AlignedGridRange::hex_dump(app_state, ui_state.right_pane).stride;
                let max_col = stride.saturating_sub(1);
                let start_pos = start_row
                    .saturating_mul(stride)
                    .saturating_add(ui_state.hex_selection_start_col.min(max_col));
                let cursor_pos = ui_state
                    .hex_cursor_index
                    .saturating_mul(stride)
                    .saturating_add(ui_state.hex_col_cursor.min(max_col));
                cursor_pos.abs_diff(start_pos) + 1
            }),
            ActivePane::Sprites => ui_state
                .sprites_selection_start
                .map(|start| ui_state.sprites_cursor_index.abs_diff(start) + 1),
            ActivePane::Charset => ui_state
                .charset_selection_start
                .map(|start| ui_state.charset_cursor_index.abs_diff(start) + 1),
            ActivePane::Bitmap => ui_state
                .bitmap_selection_start
                .map(|start| ui_state.bitmap_cursor_index.abs_diff(start) + 1),
            _ => ui_state
                .selection_start
                .map(|start| ui_state.cursor_index.abs_diff(start) + 1),
        };

        let info = format!(
            "{} | {block_info}{cursor_text} | File: {file_name}{dirty_marker}{}",
            app_state.settings.system,
            if let Some(count) = selection_count {
                format!(" | Selected: {count}")
            } else {
                String::new()
            }
        );

        let sanitized_status = widget::sanitize_terminal_text(&ui_state.status_bar.message);
        let sanitized_search = widget::sanitize_terminal_text(&ui_state.vim_search_input);
        let status_display_width = if ui_state.vim_search_active {
            // `'/'` + input + trailing block cursor cell
            widget::display_width(&sanitized_search) + 2
        } else {
            // `' '` + status message
            widget::display_width(&sanitized_status) + 1
        };
        let status_len_u16 = u16::try_from(status_display_width).unwrap_or(u16::MAX);
        let info_width = u16::try_from(widget::display_width(&info)).unwrap_or(u16::MAX);
        let half_width = area.width / 2;
        let min_left = if ui_state.vim_search_active {
            status_len_u16.saturating_add(2).min(area.width)
        } else {
            let floor = 8u16.min(half_width);
            status_len_u16.saturating_add(2).max(floor).min(half_width)
        };
        let right_width = info_width.min(area.width.saturating_sub(min_left));

        let chunks = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([
                Constraint::Fill(1),             // Message
                Constraint::Length(right_width), // Info
            ])
            .split(area);

        // Left: Status Message / Vim search
        if ui_state.vim_search_active {
            let search_line = Line::from(vec![
                Span::styled(
                    format!("/{sanitized_search}"),
                    Style::default().add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    " ",
                    Style::default()
                        .fg(ui_state.theme.status_bar_bg)
                        .bg(ui_state.theme.highlight_fg)
                        .add_modifier(Modifier::BOLD),
                ),
            ]);
            let status_msg = Paragraph::new(search_line).style(
                Style::default()
                    .bg(ui_state.theme.status_bar_bg)
                    .fg(ui_state.theme.highlight_fg),
            );
            f.render_widget(status_msg, chunks[0]);
            if chunks[0].width > 0 && chunks[0].height > 0 {
                let input_cols =
                    u16::try_from(widget::display_width(&sanitized_search)).unwrap_or(u16::MAX);
                let cursor_x = chunks[0]
                    .x
                    .saturating_add(1)
                    .saturating_add(input_cols)
                    .min(chunks[0].right().saturating_sub(1));
                f.set_cursor_position((cursor_x, chunks[0].y));
            }
        } else {
            let status_msg = Paragraph::new(Span::styled(
                format!(" {sanitized_status}"),
                Style::default().add_modifier(Modifier::BOLD),
            ))
            .style(
                Style::default()
                    .bg(ui_state.theme.status_bar_bg)
                    .fg(ui_state.theme.status_bar_fg),
            );
            f.render_widget(status_msg, chunks[0]);
        }

        let info_widget = Paragraph::new(info).alignment(Alignment::Right).style(
            Style::default()
                .bg(ui_state.theme.status_bar_bg)
                .fg(ui_state.theme.status_bar_fg),
        );
        f.render_widget(info_widget, chunks[1]);
    }

    fn handle_input(
        &mut self,
        _key: KeyEvent,
        _app_state: &mut AppState,
        _ui_state: &mut UIState,
    ) -> WidgetResult {
        WidgetResult::Ignored
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::BlockType;
    use crate::theme::Theme;
    use crossterm::event::{KeyCode, KeyModifiers};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::layout::Position;
    use std::path::PathBuf;

    #[test]
    fn test_status_bar_render_status_and_vim_search_with_selection() {
        let mut app_state = AppState::new();
        app_state
            .load_binary(Addr(0x1000), vec![0xEA; 4])
            .expect("loading test binary at $1000 should succeed");
        app_state.block_types = vec![BlockType::Code; 4];
        app_state.file_path = Some(PathBuf::from("/tmp/demo.prg"));
        app_state.disassemble();

        let mut ui_state = UIState::new(Theme::default());
        ui_state.status_bar.set_message("Custom status");
        ui_state.cursor_index = 2;
        ui_state.selection_start = Some(0);

        let backend = TestBackend::new(180, 1);
        let mut terminal = Terminal::new(backend).expect("creating test terminal should succeed");
        let mut bar = StatusBar;

        terminal
            .draw(|f| {
                bar.render(f, Rect::new(0, 0, 180, 1), &app_state, &mut ui_state);
            })
            .expect("drawing StatusBar should succeed");

        let row_str: String = (0..180)
            .map(|x| {
                terminal
                    .backend()
                    .buffer()
                    .cell((x, 0))
                    .map_or("", |c| c.symbol())
            })
            .collect();
        assert!(row_str.contains("Custom status"));
        assert!(row_str.contains("Code: $1000-$1003"));
        assert!(row_str.contains("Cursor: $1002"));
        assert!(row_str.contains("File: demo.prg"));
        assert!(!row_str.contains("File: \"demo.prg\""));
        assert!(row_str.contains("Selected: 3"));

        // Right-pane HexDump selection count is reflected when HexDump is active.
        ui_state.active_pane = ActivePane::HexDump;
        ui_state.selection_start = None;
        ui_state.hex_selection_start = Some(0);
        ui_state.hex_selection_start_col = 1;
        ui_state.hex_cursor_index = 0;
        ui_state.hex_col_cursor = 4;
        terminal
            .draw(|f| {
                bar.render(f, Rect::new(0, 0, 180, 1), &app_state, &mut ui_state);
            })
            .expect("drawing StatusBar in HexDump pane should succeed");
        let hex_row: String = (0..180)
            .map(|x| {
                terminal
                    .backend()
                    .buffer()
                    .cell((x, 0))
                    .map_or("", |c| c.symbol())
            })
            .collect();
        assert!(hex_row.contains("Selected: 4"));

        // Active vim search overrides left message with "/query".
        ui_state.vim_search_active = true;
        ui_state.vim_search_input = "lda".to_string();
        terminal
            .draw(|f| {
                bar.render(f, Rect::new(0, 0, 180, 1), &app_state, &mut ui_state);
            })
            .expect("drawing StatusBar with active vim search should succeed");
        let search_row: String = (0..180)
            .map(|x| {
                terminal
                    .backend()
                    .buffer()
                    .cell((x, 0))
                    .map_or("", |c| c.symbol())
            })
            .collect();
        assert!(search_row.contains("/lda"));

        assert_eq!(
            bar.handle_input(
                KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
                &mut app_state,
                &mut ui_state,
            ),
            WidgetResult::Ignored
        );
    }

    #[test]
    fn test_status_bar_companion_selection_and_sync_false_isolation() {
        let mut app_state = AppState::new();
        app_state
            .load_binary(Addr(0x0800), vec![0xEA; 0x4200])
            .expect("load 16.5KB binary at $0800");
        app_state.block_types = vec![BlockType::Code; 0x4200];
        app_state.disassemble();

        let mut ui_state = UIState::new(Theme::default());
        let mut terminal = Terminal::new(TestBackend::new(180, 1)).expect("create 180x1 terminal");
        let bar = StatusBar;

        let render_row =
            |terminal: &mut Terminal<TestBackend>, app: &AppState, ui: &mut UIState| -> String {
                terminal
                    .draw(|f| bar.render(f, Rect::new(0, 0, 180, 1), app, ui))
                    .expect("draw status bar row");
                (0..180)
                    .map(|x| {
                        terminal
                            .backend()
                            .buffer()
                            .cell((x, 0))
                            .map_or("", |cell| cell.symbol())
                    })
                    .collect()
            };

        // 1. Tier 1 passive focus: no "Selected:" badge on Sprites, Charset, or Bitmap.
        for pane in [ActivePane::Sprites, ActivePane::Charset, ActivePane::Bitmap] {
            ui_state.active_pane = pane;
            let row = render_row(&mut terminal, &app_state, &mut ui_state);
            assert!(
                !row.contains("Selected:"),
                "Tier 1 passive focus in {pane:?} must not show Selected:, got: '{row}'"
            );
        }

        // 2. Tier 2 active selection: Selected: N per pane.
        ui_state.active_pane = ActivePane::Sprites;
        ui_state.sprites_selection_start = Some(2);
        ui_state.sprites_cursor_index = 1;
        assert!(render_row(&mut terminal, &app_state, &mut ui_state).contains("Selected: 2"));

        ui_state.active_pane = ActivePane::Charset;
        ui_state.charset_selection_start = Some(3);
        ui_state.charset_cursor_index = 3;
        assert!(render_row(&mut terminal, &app_state, &mut ui_state).contains("Selected: 1"));

        ui_state.active_pane = ActivePane::Bitmap;
        ui_state.bitmap_selection_start = Some(0);
        ui_state.bitmap_cursor_index = 1;
        assert!(render_row(&mut terminal, &app_state, &mut ui_state).contains("Selected: 2"));

        // 3. sync_*_view == false isolation: Disassembly selection must NOT leak into companion panes.
        ui_state.selection_start = Some(0);
        ui_state.cursor_index = 4;
        ui_state.sprites_selection_start = None;
        ui_state.charset_selection_start = None;
        ui_state.bitmap_selection_start = None;
        ui_state.hex_selection_start = None;

        for pane in [
            ActivePane::Sprites,
            ActivePane::Charset,
            ActivePane::Bitmap,
            ActivePane::HexDump,
        ] {
            ui_state.active_pane = pane;
            let row = render_row(&mut terminal, &app_state, &mut ui_state);
            assert!(
                !row.contains("Selected:"),
                "Pane {pane:?} must not leak Disassembly selection count, got: '{row}'"
            );
        }

        ui_state.active_pane = ActivePane::Disassembly;
        assert!(render_row(&mut terminal, &app_state, &mut ui_state).contains("Selected: 5"));
    }

    #[test]
    fn test_status_bar_renders_relocated_and_non_addressable_context() {
        use regenerator2000_core::state::{AddressRegion, RegionId};

        let mut app_state = AppState::new();
        app_state
            .load_binary(Addr(0x0800), vec![0xEA; 12])
            .expect("load 12-byte fixture");
        app_state.block_types = vec![BlockType::Code; 12];
        app_state
            .create_add_region_command(AddressRegion {
                id: RegionId(1),
                file_start: 4,
                file_end: 8,
                kind: RegionKind::Relocated {
                    runtime_origin: Addr(0x0334),
                },
                name: Some("irq_stub".to_string()),
                pre_label: None,
                disallow_inward: false,
                disallow_outward: false,
            })
            .expect("R1")
            .apply(&mut app_state);
        app_state
            .create_add_region_command(AddressRegion {
                id: RegionId(2),
                file_start: 8,
                file_end: 12,
                kind: RegionKind::NonAddressable,
                name: None,
                pre_label: None,
                disallow_inward: false,
                disallow_outward: false,
            })
            .expect("R2")
            .apply(&mut app_state);
        app_state.disassemble();

        let mut ui_state = UIState::new(Theme::default());
        let mut terminal = Terminal::new(TestBackend::new(240, 1)).expect("create 240x1 terminal");
        let bar = StatusBar;

        let mut render_row = |app: &AppState, ui: &mut UIState| -> String {
            terminal
                .draw(|f| bar.render(f, Rect::new(0, 0, 240, 1), app, ui))
                .expect("draw status bar");
            (0..240)
                .map(|x| {
                    terminal
                        .backend()
                        .buffer()
                        .cell((x, 0))
                        .map_or("", |c| c.symbol())
                })
                .collect()
        };

        ui_state.cursor_index = app_state
            .line_index_containing_offset(4)
            .expect("R1 start line");
        let r1_row = render_row(&app_state, &mut ui_state);
        assert!(
            r1_row.contains("Addr: $0334 (File: +$0004 / $0804) [R1: irq_stub]"),
            "Expected relocated status info, got: '{r1_row}'"
        );

        ui_state.cursor_index = app_state
            .line_index_containing_offset(8)
            .expect("NA start line");
        let na_row = render_row(&app_state, &mut ui_state);
        assert!(
            na_row.contains("Non-Addressable (File: +$0008) [NA]"),
            "Expected non-addressable status info, got: '{na_row}'"
        );

        ui_state.cursor_index = app_state
            .disassembly
            .iter()
            .position(|l| {
                l.region_id == Some(RegionId(2))
                    && matches!(l.kind, DisassemblyLineKind::HeaderComment)
            })
            .expect("NonAddressable banner");
        let banner_row = render_row(&app_state, &mut ui_state);
        assert!(
            banner_row.contains("Non-Addressable (File: +$0008) [NA]"),
            "Expected NonAddressable banner status info, got: '{banner_row}'"
        );
        assert!(!banner_row.contains("Cursor: $"));

        // Relocated R1 banner (`RegionStart(1)`) must also include `[R1: irq_stub]` tag.
        ui_state.cursor_index = app_state
            .disassembly
            .iter()
            .position(|l| l.kind == DisassemblyLineKind::RegionStart(RegionId(1)))
            .expect("R1 RegionStart banner");
        let r1_banner_row = render_row(&app_state, &mut ui_state);
        assert!(
            r1_banner_row.contains("Addr: $0334 (File: +$0004 / $0804) [R1: irq_stub]"),
            "Expected Relocated banner status info with region name, got: '{r1_banner_row}'"
        );
    }

    #[test]
    fn test_status_bar_dirty_marker_dynamic_split_and_vim_cursor() {
        let mut app_state = AppState::new();
        app_state
            .load_binary(Addr(0x1000), vec![0xEA; 4])
            .expect("load fixture");
        app_state.block_types = vec![BlockType::Code; 4];
        app_state.file_path = Some(PathBuf::from("/tmp/demo.prg"));
        app_state.disassemble();

        let mut ui_state = UIState::new(Theme::default());
        ui_state.status_bar.set_message("Ready");
        let bar = StatusBar;

        // Clean state shows no '*' next to filename, even on a 90-column terminal where a 50/50 split would clip.
        let mut terminal = Terminal::new(TestBackend::new(90, 1)).expect("create 90x1 terminal");
        terminal
            .draw(|f| bar.render(f, Rect::new(0, 0, 90, 1), &app_state, &mut ui_state))
            .expect("draw clean status bar");
        let clean_row: String = (0..90)
            .map(|x| {
                terminal
                    .backend()
                    .buffer()
                    .cell((x, 0))
                    .map_or("", |c| c.symbol())
            })
            .collect();
        assert!(
            clean_row.contains("File: demo.prg") && !clean_row.contains("demo.prg*"),
            "clean state should not show dirty '*', got: '{clean_row}'"
        );
        assert!(
            clean_row.contains(
                "Commodore 64 | 64tass | Code: $1000-$1003 | Cursor: $1000 | File: demo.prg"
            ),
            "90-col dynamic split should preserve full right info, got: '{clean_row}'"
        );

        // Dirty state appends '*'.
        app_state.set_bookmark(Addr(0x1000), Some("bm".to_string()));
        assert!(app_state.is_dirty());
        terminal
            .draw(|f| bar.render(f, Rect::new(0, 0, 90, 1), &app_state, &mut ui_state))
            .expect("draw dirty status bar");
        let dirty_row: String = (0..90)
            .map(|x| {
                terminal
                    .backend()
                    .buffer()
                    .cell((x, 0))
                    .map_or("", |c| c.symbol())
            })
            .collect();
        assert!(
            dirty_row.contains("File: demo.prg*"),
            "dirty state should show '*', got: '{dirty_row}'"
        );

        // Active vim search places cursor at column 1 + input length.
        ui_state.vim_search_active = true;
        ui_state.vim_search_input = "lda".to_string();
        terminal
            .draw(|f| bar.render(f, Rect::new(0, 0, 90, 1), &app_state, &mut ui_state))
            .expect("draw vim search status bar");
        assert_eq!(
            terminal
                .get_cursor_position()
                .expect("cursor position should be readable"),
            Position::new(4, 0)
        );
    }

    #[test]
    fn status_bar_strips_escape_sequences_from_filename_and_status() {
        let mut app_state = AppState::new();
        app_state
            .load_binary(Addr(0x1000), vec![0xEA, 0x60])
            .expect("load fixture");
        app_state.file_path = Some(PathBuf::from("/tmp/evil\x1b[31m.prg"));
        let mut ui_state = UIState::new(Theme::default());
        ui_state.set_status_message("ok\x1b]2;pwn\x07done");

        let backend = TestBackend::new(100, 1);
        let mut terminal = Terminal::new(backend).expect("create test terminal");
        let bar = StatusBar;
        terminal
            .draw(|f| bar.render(f, Rect::new(0, 0, 100, 1), &app_state, &mut ui_state))
            .expect("draw status bar");

        let row: String = (0..100)
            .map(|x| {
                terminal
                    .backend()
                    .buffer()
                    .cell((x, 0))
                    .map_or("", |c| c.symbol())
            })
            .collect();
        assert!(
            !row.chars().any(char::is_control),
            "row must contain no control chars: {row:?}"
        );
        assert!(
            row.contains("ok]2;pwndone"),
            "sanitized status missing: {row:?}"
        );
        assert!(
            row.contains("File: evil[31m.prg"),
            "sanitized filename missing: {row:?}"
        );
    }
}
