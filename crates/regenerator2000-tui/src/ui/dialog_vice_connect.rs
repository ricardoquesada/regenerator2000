//! Modal dialog for entering a VICE binary monitor host and port address.

use crate::state::AppState;
use crate::state::actions::AppAction;
use crate::ui::widget::{self, Widget, WidgetResult};
use crate::ui_state::UIState;
use crate::utils;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::widgets::{Clear, Paragraph};
use ratatui_textarea::{CursorMove, TextArea};

/// Default VICE binary monitor endpoint used when no previous address is saved.
const DEFAULT_VICE_ADDRESS: &str = "localhost:6502";

/// Modal prompt for connecting to a running VICE emulator instance.
pub struct ViceConnectDialog {
    /// Single-line text editor containing the `host:port` endpoint string.
    pub textarea: TextArea<'static>,
}

impl Default for ViceConnectDialog {
    fn default() -> Self {
        Self::new()
    }
}

impl ViceConnectDialog {
    /// Creates a [`ViceConnectDialog`] pre-filled with `"localhost:6502"`.
    #[must_use]
    pub fn new() -> Self {
        Self::new_with_address(DEFAULT_VICE_ADDRESS)
    }

    /// Creates a [`ViceConnectDialog`] pre-filled with `initial`, falling back to `"localhost:6502"`.
    #[must_use]
    pub fn new_with_address(initial: &str) -> Self {
        let initial = initial.trim();
        let endpoint = if initial.is_empty() {
            DEFAULT_VICE_ADDRESS
        } else {
            initial
        };
        let mut textarea = TextArea::default();
        textarea.insert_str(endpoint);
        textarea.move_cursor(CursorMove::End);
        Self { textarea }
    }
}

impl Widget for ViceConnectDialog {
    fn render(&self, f: &mut Frame, area: Rect, _app_state: &AppState, ui_state: &mut UIState) {
        let theme = &ui_state.theme;
        let block = widget::create_dialog_block(" Connect to VICE ", theme);

        let area = utils::centered_rect_adaptive(30, 52, 0, 4, area);
        ui_state.active_dialog_area = area;
        f.render_widget(Clear, area);
        f.render_widget(block.clone(), area);

        let inner = block.inner(area);
        let layout = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Length(1), Constraint::Length(1)])
            .split(inner);

        let mut textarea = self.textarea.clone();
        textarea.set_style(
            Style::default()
                .fg(theme.highlight_fg)
                .add_modifier(Modifier::BOLD),
        );
        textarea.set_cursor_style(Style::default().add_modifier(Modifier::REVERSED));
        textarea.set_cursor_line_style(Style::default());
        f.render_widget(&textarea, layout[0]);

        f.render_widget(
            Paragraph::new("Enter: Connect  |  Esc: Cancel  |  Ctrl+U: Clear")
                .style(Style::default().fg(theme.comment)),
            layout[1],
        );
    }

    fn handle_input(
        &mut self,
        key: KeyEvent,
        _app_state: &mut AppState,
        ui_state: &mut UIState,
    ) -> WidgetResult {
        match key.code {
            KeyCode::Esc => {
                ui_state.set_status_message("Ready");
                WidgetResult::Close
            }
            KeyCode::Enter => {
                let input = self.textarea.lines().join("").trim().to_string();
                if input.is_empty() {
                    WidgetResult::Close
                } else {
                    WidgetResult::Action(AppAction::ViceConnectAddress(input))
                }
            }
            KeyCode::Char(c) if key.modifiers.contains(KeyModifiers::CONTROL) => {
                // Block Ctrl+J/M/O (including Ctrl+Shift+J/M/O) so input stays strictly single-line.
                if !matches!(c.to_ascii_lowercase(), 'j' | 'm' | 'o') {
                    self.textarea.input(key);
                }
                WidgetResult::Handled
            }
            KeyCode::Char(c) => {
                if !key.modifiers.contains(KeyModifiers::ALT)
                    && (c.is_ascii_alphanumeric() || matches!(c, '.' | ':' | '-' | '[' | ']'))
                {
                    self.textarea.input(key);
                }
                WidgetResult::Handled
            }
            _ => {
                self.textarea.input(key);
                WidgetResult::Handled
            }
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
    use crate::theme::Theme;
    use crossterm::event::KeyModifiers;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Cell;

    #[test]
    fn test_vice_connect_dialog_default_filtering_and_submit() {
        let mut app_state = AppState::new();
        let mut ui_state = UIState::new(Theme::default());
        let mut dialog = ViceConnectDialog::new();

        assert_eq!(dialog.textarea.lines().join(""), "localhost:6502");

        // Invalid character '/' is ignored; valid character '1' is appended.
        dialog.handle_input(
            KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        dialog.handle_input(
            KeyEvent::new(KeyCode::Char('1'), KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.textarea.lines().join(""), "localhost:65021");

        let backend = TestBackend::new(80, 10);
        let mut terminal = Terminal::new(backend).expect("creating test terminal should succeed");
        terminal
            .draw(|f| {
                dialog.render(f, f.area(), &app_state, &mut ui_state);
            })
            .expect("drawing ViceConnectDialog should succeed");

        assert_eq!(
            dialog.handle_input(
                KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
                &mut app_state,
                &mut ui_state,
            ),
            WidgetResult::Action(AppAction::ViceConnectAddress("localhost:65021".to_string()))
        );

        assert_eq!(
            dialog.handle_input(
                KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
                &mut app_state,
                &mut ui_state,
            ),
            WidgetResult::Close
        );
    }

    #[test]
    fn test_vice_connect_dialog_with_address_ctrl_u_hint_and_mouse() {
        let mut app_state = AppState::new();
        let mut ui_state = UIState::new(Theme::default());
        let mut dialog = ViceConnectDialog::new_with_address("192.168.1.5:6502");
        assert_eq!(dialog.textarea.lines().join(""), "192.168.1.5:6502");

        let backend = TestBackend::new(80, 12);
        let mut terminal = Terminal::new(backend).expect("creating test terminal should succeed");
        terminal
            .draw(|f| {
                dialog.render(f, f.area(), &app_state, &mut ui_state);
            })
            .expect("drawing ViceConnectDialog should succeed");

        let rendered: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(Cell::symbol)
            .collect();
        assert!(
            rendered.contains("Enter: Connect"),
            "dialog footer must include Connect hint: {rendered}"
        );
        assert!(
            rendered.contains("Ctrl+U: Clear"),
            "dialog footer must include Ctrl+U clear hint: {rendered}"
        );

        // Ctrl+U clears the input buffer cleanly.
        dialog.handle_input(
            KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.textarea.lines().join(""), "");

        // Alt+/ and Ctrl+Shift+M/J must not insert invalid chars or create multiple lines.
        dialog.handle_input(
            KeyEvent::new(KeyCode::Char('/'), KeyModifiers::ALT),
            &mut app_state,
            &mut ui_state,
        );
        dialog.handle_input(
            KeyEvent::new(
                KeyCode::Char('M'),
                KeyModifiers::CONTROL | KeyModifiers::SHIFT,
            ),
            &mut app_state,
            &mut ui_state,
        );
        dialog.handle_input(
            KeyEvent::new(
                KeyCode::Char('j'),
                KeyModifiers::CONTROL | KeyModifiers::SHIFT,
            ),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.textarea.lines().len(), 1);
        assert_eq!(dialog.textarea.lines().join(""), "");

        // Outside click closes dialog.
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
