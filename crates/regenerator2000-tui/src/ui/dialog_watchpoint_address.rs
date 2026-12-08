//! Modal dialog for toggling a VICE memory watchpoint (`W`, `R`, or `R/W`) at an address.

use crate::state::actions::AppAction;
use crate::state::{Addr, AppState};
use crate::ui::widget::{self, Widget, WidgetResult};
use crate::ui_state::UIState;
use crate::utils;
use crate::vice::state::{BreakpointKind, ViceBreakpoint};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};

/// Modal dialog for entering a target address and selecting watchpoint access kind.
pub struct WatchpointAddressDialog {
    /// Hex address input buffer.
    pub input: String,
    /// Watchpoint mode (`Store`, `Load`, or `LoadStore`).
    pub kind: BreakpointKind,
}

impl WatchpointAddressDialog {
    /// Creates a [`WatchpointAddressDialog`], optionally pre-filled with `prefill`.
    #[must_use]
    pub fn new(prefill: Option<u16>) -> Self {
        Self {
            input: prefill.map(|a| format!("{a:04X}")).unwrap_or_default(),
            kind: BreakpointKind::Store, // W default
        }
    }

    fn cycle_kind(&mut self) {
        self.kind = match self.kind {
            BreakpointKind::Store => BreakpointKind::Load,
            BreakpointKind::Load => BreakpointKind::LoadStore,
            BreakpointKind::LoadStore => BreakpointKind::Store,
            BreakpointKind::Exec => BreakpointKind::Store,
        };
    }

    fn existing_watchpoint<'app>(
        input: &str,
        app_state: &'app AppState,
    ) -> Option<&'app ViceBreakpoint> {
        u16::from_str_radix(input, 16).ok().and_then(|addr| {
            app_state
                .vice_state
                .breakpoints
                .iter()
                .find(|bp| bp.address == addr && bp.kind != BreakpointKind::Exec)
        })
    }
}

impl Widget for WatchpointAddressDialog {
    fn render(&self, f: &mut Frame, area: Rect, app_state: &AppState, ui_state: &mut UIState) {
        let theme = &ui_state.theme;
        let block = widget::create_dialog_block(" Watchpoint ", theme);

        let area = utils::centered_rect_adaptive(30, 40, 0, 4, area);
        ui_state.active_dialog_area = area;
        f.render_widget(Clear, area);

        let dollar = Style::default().fg(theme.comment);
        let addr_style = Style::default()
            .fg(theme.highlight_fg)
            .add_modifier(Modifier::BOLD);
        let dim = Style::default().fg(theme.comment);
        let sel = Style::default()
            .fg(theme.highlight_fg)
            .add_modifier(Modifier::BOLD);
        let unsel = Style::default()
            .fg(theme.comment)
            .add_modifier(Modifier::DIM);
        let warn = Style::default().fg(Color::Red).add_modifier(Modifier::BOLD);

        let addr_line = Line::from(vec![
            Span::styled("$", dollar),
            Span::styled(self.input.clone(), addr_style),
        ]);

        let status_line = match Self::existing_watchpoint(&self.input, app_state) {
            Some(bp) => Line::from(vec![
                Span::styled("● ", warn),
                Span::styled(
                    format!("${:04X} [{}] — Enter removes", bp.address, bp.kind.label()),
                    dim,
                ),
            ]),
            None => Line::from(vec![
                Span::styled(
                    "[W]",
                    if self.kind == BreakpointKind::Store {
                        sel
                    } else {
                        unsel
                    },
                ),
                Span::raw("  "),
                Span::styled(
                    "[R]",
                    if self.kind == BreakpointKind::Load {
                        sel
                    } else {
                        unsel
                    },
                ),
                Span::raw("  "),
                Span::styled(
                    "[RW]",
                    if self.kind == BreakpointKind::LoadStore {
                        sel
                    } else {
                        unsel
                    },
                ),
                Span::styled("  Tab", dim),
            ]),
        };

        let para = Paragraph::new(vec![addr_line, status_line]).block(block);
        f.render_widget(para, area);

        // Show blinking cursor at end of input (after "$" prefix), clamped to dialog bounds
        if area.width > 2 && area.height > 1 {
            let cursor_x = area
                .x
                .saturating_add(2)
                .saturating_add(self.input.chars().count() as u16)
                .min(area.right().saturating_sub(2));
            f.set_cursor_position((cursor_x, area.y + 1));
        }
    }

    fn handle_input(
        &mut self,
        key: KeyEvent,
        app_state: &mut AppState,
        ui_state: &mut UIState,
    ) -> WidgetResult {
        match key.code {
            KeyCode::Esc => {
                ui_state.set_status_message("Ready");
                WidgetResult::Close
            }
            KeyCode::Tab => {
                // Only cycle type when no existing watchpoint at this address
                if Self::existing_watchpoint(&self.input, app_state).is_none() {
                    self.cycle_kind();
                }
                WidgetResult::Handled
            }
            KeyCode::Enter => {
                if let Ok(addr) = u16::from_str_radix(&self.input, 16) {
                    // If a watchpoint already exists, remove it (use its kind to trigger toggle)
                    let kind = Self::existing_watchpoint(&self.input, app_state)
                        .map_or(self.kind, |bp| bp.kind);
                    WidgetResult::Action(AppAction::ViceSetWatchpoint {
                        address: Addr(addr),
                        kind,
                    })
                } else if self.input.is_empty() {
                    WidgetResult::Close
                } else {
                    ui_state.set_status_message("Invalid hex address");
                    WidgetResult::Handled
                }
            }
            KeyCode::Backspace => {
                self.input.pop();
                WidgetResult::Handled
            }
            KeyCode::Char('u') if key.modifiers == KeyModifiers::CONTROL => {
                self.input.clear();
                WidgetResult::Handled
            }
            KeyCode::Char(c)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                widget::push_filtered_hex_char(&mut self.input, c, 4);
                WidgetResult::Handled
            }
            _ => WidgetResult::Handled,
        }
    }

    fn handle_mouse(
        &mut self,
        mouse: MouseEvent,
        app_state: &mut AppState,
        ui_state: &mut UIState,
    ) -> WidgetResult {
        let area = ui_state.active_dialog_area;
        if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left)) && area.width > 0 {
            if !widget::rect_contains(area, mouse.column, mouse.row) {
                ui_state.set_status_message("Ready");
                return WidgetResult::Close;
            }
            // Clicking the second inner row (y + 2) cycles watchpoint mode when creating a new one.
            if mouse.row == area.y.saturating_add(2)
                && Self::existing_watchpoint(&self.input, app_state).is_none()
            {
                self.cycle_kind();
            }
        }
        WidgetResult::Handled
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Theme;
    use crate::vice::state::ViceBreakpoint;
    use crossterm::event::KeyModifiers;
    use ratatui::Terminal;
    use ratatui::backend::{Backend, TestBackend};

    #[test]
    fn test_watchpoint_dialog_cycle_kind_and_existing_watchpoint_toggle() {
        let mut app_state = AppState::new();
        let mut ui_state = UIState::new(Theme::default());
        let mut dialog = WatchpointAddressDialog::new(None);

        // Type "d020g" -> filters 'g' and uppercases to "D020".
        for ch in ['d', '0', '2', '0', 'g'] {
            dialog.handle_input(
                KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE),
                &mut app_state,
                &mut ui_state,
            );
        }
        assert_eq!(dialog.input, "D020");

        // Tab cycles Store -> Load -> LoadStore -> Store.
        assert_eq!(dialog.kind, BreakpointKind::Store);
        dialog.handle_input(
            KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.kind, BreakpointKind::Load);
        dialog.handle_input(
            KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.kind, BreakpointKind::LoadStore);

        assert_eq!(
            dialog.handle_input(
                KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
                &mut app_state,
                &mut ui_state,
            ),
            WidgetResult::Action(AppAction::ViceSetWatchpoint {
                address: Addr(0xD020),
                kind: BreakpointKind::LoadStore,
            })
        );

        // When a watchpoint already exists at $D020, Tab is ignored and Enter uses the existing kind.
        app_state.vice_state.breakpoints.push(ViceBreakpoint {
            id: 1,
            address: 0xD020,
            enabled: true,
            kind: BreakpointKind::Load,
        });
        dialog.kind = BreakpointKind::Store;
        dialog.handle_input(
            KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.kind, BreakpointKind::Store);

        let backend = TestBackend::new(80, 10);
        let mut terminal = Terminal::new(backend).expect("creating test terminal should succeed");
        terminal
            .draw(|f| {
                dialog.render(f, f.area(), &app_state, &mut ui_state);
            })
            .expect("drawing WatchpointAddressDialog should succeed");

        assert_eq!(
            dialog.handle_input(
                KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
                &mut app_state,
                &mut ui_state,
            ),
            WidgetResult::Action(AppAction::ViceSetWatchpoint {
                address: Addr(0xD020),
                kind: BreakpointKind::Load,
            })
        );

        // Rendering on a narrow 8x4 terminal clamps cursor inside bounds.
        let narrow_backend = TestBackend::new(8, 4);
        let mut narrow_terminal =
            Terminal::new(narrow_backend).expect("creating narrow test terminal should succeed");
        narrow_terminal
            .draw(|f| {
                dialog.render(f, f.area(), &app_state, &mut ui_state);
            })
            .expect("drawing WatchpointAddressDialog on narrow terminal should succeed");
        let pos = Backend::get_cursor_position(narrow_terminal.backend_mut())
            .expect("reading narrow terminal cursor position should succeed");
        assert!(
            pos.x < 8 && pos.y < 4,
            "Expected clamped cursor inside 8x4 terminal, got {pos:?}"
        );

        // Ctrl+A does not append 'A', Ctrl+U clears, and 0x/$ prefixes are stripped.
        dialog.handle_input(
            KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.input, "D020");
        dialog.handle_input(
            KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.input, "");
        for ch in ['0', 'x', 'd', '0', '2', '1'] {
            dialog.handle_input(
                KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE),
                &mut app_state,
                &mut ui_state,
            );
        }
        assert_eq!(dialog.input, "D021");

        // Render on 80x10 then test click on mode row cycles kind and outside click closes.
        terminal
            .draw(|f| {
                dialog.render(f, f.area(), &app_state, &mut ui_state);
            })
            .expect("redrawing WatchpointAddressDialog should succeed");
        let mode_row = ui_state.active_dialog_area.y + 2;
        let mode_col = ui_state.active_dialog_area.x + 2;
        dialog.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: mode_col,
                row: mode_row,
                modifiers: KeyModifiers::NONE,
            },
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.kind, BreakpointKind::Load);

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
