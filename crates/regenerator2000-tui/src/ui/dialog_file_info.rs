//! Modal dialog displaying loaded binary metadata, entropy, and packer details.

use crate::state::AppState;
use crate::ui::widget::{self, Widget, WidgetResult};
use crate::ui_state::UIState;
use crate::utils;
use crossterm::event::{KeyCode, KeyEvent, MouseButton, MouseEvent, MouseEventKind};
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};
use regenerator2000_core::state::FileInfo;
use std::sync::OnceLock;

/// Modal dialog summarizing the loaded binary's address span, entropy, and packer status.
pub struct FileInfoDialog {
    cached_file_info: OnceLock<FileInfo>,
}

impl Default for FileInfoDialog {
    fn default() -> Self {
        Self::new()
    }
}

impl FileInfoDialog {
    #[must_use]
    pub fn new() -> Self {
        Self {
            cached_file_info: OnceLock::new(),
        }
    }
}

impl Widget for FileInfoDialog {
    fn render(&self, f: &mut Frame, area: Rect, app_state: &AppState, ui_state: &mut UIState) {
        let theme = &ui_state.theme;
        let title = " File Info ";

        let block = widget::create_dialog_block(title, theme);

        let area = utils::centered_rect_adaptive(56, 64, 20, 10, area);
        ui_state.active_dialog_area = area;

        f.render_widget(Clear, area);
        f.render_widget(block.clone(), area);

        let inner = block.inner(area);

        let layout = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Min(6),    // Info lines
                Constraint::Length(1), // Gap
                Constraint::Length(1), // Footer
            ])
            .split(inner);

        let info = self.cached_file_info.get_or_init(|| app_state.file_info());

        let label_style = Style::default().fg(theme.dialog_fg);
        let val_style = Style::default()
            .fg(theme.highlight_fg)
            .add_modifier(Modifier::BOLD);

        // 1. Start / End Address & Size
        let range_str = format!(
            "${:04X} - ${:04X}  ({} bytes)",
            info.start_addr.0, info.end_addr.0, info.size
        );
        let line_range = Line::from(vec![
            Span::styled("Start / End Address: ", label_style),
            Span::styled(range_str, val_style),
        ]);

        // 2. Entry Point Address
        let entry_str = match info.entry_point {
            Some(ep) => format!("${:04X}", ep.0),
            None => "N/A".to_string(),
        };
        let line_entry = Line::from(vec![
            Span::styled("Entry Point Address: ", label_style),
            Span::styled(entry_str, val_style),
        ]);

        // 3. Entropy
        let entropy_note = if info.entropy > app_state.system_config.entropy_threshold {
            " (High / Likely Compressed)"
        } else {
            " (Normal)"
        };
        let entropy_str = format!("{:.2} / 8.00{}", info.entropy, entropy_note);
        let entropy_style = if info.entropy > app_state.system_config.entropy_threshold {
            Style::default()
                .fg(theme.error_fg)
                .add_modifier(Modifier::BOLD)
        } else {
            val_style
        };
        let line_entropy = Line::from(vec![
            Span::styled("Entropy:             ", label_style),
            Span::styled(entropy_str, entropy_style),
        ]);

        // 4. Packer
        let (packer_str, packer_style) = if let Some(name) = info.packer_name {
            (
                name.to_string(),
                Style::default()
                    .fg(theme.highlight_fg)
                    .add_modifier(Modifier::BOLD),
            )
        } else if info.entropy > app_state.system_config.entropy_threshold {
            (
                "unknown".to_string(),
                Style::default()
                    .fg(theme.error_fg)
                    .add_modifier(Modifier::BOLD),
            )
        } else {
            ("none".to_string(), val_style)
        };
        let line_packed = Line::from(vec![
            Span::styled("Packer:              ", label_style),
            Span::styled(packer_str, packer_style),
        ]);

        let text = vec![
            Line::from(""),
            line_range,
            line_entry,
            line_entropy,
            line_packed,
        ];

        let paragraph = Paragraph::new(text).alignment(Alignment::Left);
        f.render_widget(paragraph, layout[0]);

        let footer = Paragraph::new("Press Enter or Esc to continue")
            .alignment(Alignment::Center)
            .style(val_style);

        f.render_widget(footer, layout[2]);
    }

    fn handle_input(
        &mut self,
        key: KeyEvent,
        _app_state: &mut AppState,
        _ui_state: &mut UIState,
    ) -> WidgetResult {
        match key.code {
            KeyCode::Enter
            | KeyCode::Esc
            | KeyCode::Char(' ')
            | KeyCode::Char('q')
            | KeyCode::Char('Q') => WidgetResult::Close,
            _ => WidgetResult::Handled,
        }
    }

    fn handle_mouse(
        &mut self,
        mouse: MouseEvent,
        _app_state: &mut AppState,
        ui_state: &mut UIState,
    ) -> WidgetResult {
        if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left))
            && ui_state.active_dialog_area.width > 0
            && !widget::rect_contains(ui_state.active_dialog_area, mouse.column, mouse.row)
        {
            ui_state.set_status_message("Ready");
            return WidgetResult::Close;
        }
        WidgetResult::Handled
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
    fn test_file_info_dialog_render_caches_info_and_closes_on_keys() {
        let mut app_state = AppState::new();
        app_state
            .load_binary(Addr(0x0801), vec![0xEA; 128])
            .expect("loading test binary at $0801 should succeed");
        let mut ui_state = UIState::new(Theme::default());
        let mut dialog = FileInfoDialog::new();

        let backend = TestBackend::new(100, 24);
        let mut terminal = Terminal::new(backend).expect("creating test terminal should succeed");
        terminal
            .draw(|f| {
                dialog.render(f, f.area(), &app_state, &mut ui_state);
            })
            .expect("drawing FileInfoDialog should succeed");

        assert!(dialog.cached_file_info.get().is_some());
        let rendered: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(Cell::symbol)
            .collect();
        assert!(rendered.contains("$0801 - $0880  (128 bytes)"));
        assert!(rendered.contains("Entropy:"));

        assert_eq!(
            dialog.handle_input(
                KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE),
                &mut app_state,
                &mut ui_state,
            ),
            WidgetResult::Handled
        );
        for key in [KeyCode::Enter, KeyCode::Esc, KeyCode::Char('q')] {
            assert_eq!(
                dialog.handle_input(
                    KeyEvent::new(key, KeyModifiers::NONE),
                    &mut app_state,
                    &mut ui_state,
                ),
                WidgetResult::Close
            );
        }
    }

    #[test]
    fn test_file_info_dialog_80x24_does_not_clip_entropy_and_closes_on_outside_click() {
        let mut app_state = AppState::new();
        app_state
            .load_binary(Addr(0x0801), (0..=255u8).collect())
            .expect("loading high-entropy test binary should succeed");
        let mut ui_state = UIState::new(Theme::default());
        let mut dialog = FileInfoDialog::new();

        let backend = TestBackend::new(80, 24);
        let mut terminal = Terminal::new(backend).expect("creating test terminal should succeed");
        terminal
            .draw(|f| {
                dialog.render(f, f.area(), &app_state, &mut ui_state);
            })
            .expect("drawing FileInfoDialog at 80x24 should succeed");

        let rendered: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(Cell::symbol)
            .collect();
        assert!(
            rendered.contains("(High / Likely Compressed)"),
            "Entropy note must not clip on 80x24 terminal: {rendered}"
        );

        assert_eq!(
            dialog.handle_mouse(
                MouseEvent {
                    kind: MouseEventKind::Down(MouseButton::Left),
                    column: 0,
                    row: 0,
                    modifiers: KeyModifiers::NONE,
                },
                &mut app_state,
                &mut ui_state,
            ),
            WidgetResult::Close
        );
    }
}
