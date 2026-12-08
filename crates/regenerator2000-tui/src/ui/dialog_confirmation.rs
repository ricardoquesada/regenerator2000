//! Generic modal confirmation dialog for destructive or pending [`AppAction`] items.

use crate::state::AppState;
use crate::state::actions::AppAction;
use crate::ui::widget::{self, Widget, WidgetResult};
use crate::ui_state::UIState;
use crate::utils;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph, Wrap};
use std::cell::Cell;

const PROCEED_LABEL: &str = "[Y/Enter: Proceed]";
const CANCEL_LABEL: &str = "[N/Esc: Cancel]";
const BUTTON_GAP: &str = "   ";

/// Modal prompt asking the user to confirm or cancel an [`AppAction`].
pub struct ConfirmationDialog {
    /// Dialog title shown in the border.
    pub title: String,
    /// Explanatory confirmation question shown to the user.
    pub message: String,
    /// Action wrapped in [`AppAction::Confirmed`] when confirmed.
    pub action: AppAction,
    dialog_area: Cell<Rect>,
    proceed_area: Cell<Rect>,
    cancel_area: Cell<Rect>,
}

impl ConfirmationDialog {
    /// Creates a new [`ConfirmationDialog`] for `title`, `message`, and `action`.
    #[must_use]
    pub fn new(title: impl Into<String>, message: impl Into<String>, action: AppAction) -> Self {
        Self {
            title: title.into(),
            message: message.into(),
            action,
            dialog_area: Cell::new(Rect::default()),
            proceed_area: Cell::new(Rect::default()),
            cancel_area: Cell::new(Rect::default()),
        }
    }
}

impl Widget for ConfirmationDialog {
    fn render(&self, f: &mut Frame, area: Rect, _app_state: &AppState, ui_state: &mut UIState) {
        let theme = &ui_state.theme;
        let title = format!(" {} ", self.title);
        let block = widget::create_dialog_block(&title, theme);

        let area = utils::centered_rect_adaptive(55, 50, 0, 7, area);
        self.dialog_area.set(area);
        ui_state.active_dialog_area = area;
        f.render_widget(Clear, area);
        f.render_widget(block.clone(), area);

        let inner = block.inner(area);

        let layout = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Min(2),    // Message (wraps on narrow terminals)
                Constraint::Length(1), // Gap
                Constraint::Length(1), // Action buttons
            ])
            .split(inner);

        let message = Paragraph::new(self.message.clone())
            .alignment(Alignment::Center)
            .wrap(Wrap { trim: true })
            .style(
                Style::default()
                    .fg(theme.dialog_fg)
                    .add_modifier(Modifier::BOLD),
            );

        f.render_widget(message, layout[0]);

        let proceed_w = u16::try_from(PROCEED_LABEL.len()).unwrap_or(u16::MAX);
        let cancel_w = u16::try_from(CANCEL_LABEL.len()).unwrap_or(u16::MAX);
        let gap_w = u16::try_from(BUTTON_GAP.len()).unwrap_or(u16::MAX);
        let total_w = proceed_w + gap_w + cancel_w;
        let btn_area = layout[2];
        let start_x = btn_area
            .x
            .saturating_add(btn_area.width.saturating_sub(total_w) / 2);
        self.proceed_area
            .set(Rect::new(start_x, btn_area.y, proceed_w, 1));
        self.cancel_area.set(Rect::new(
            start_x.saturating_add(proceed_w + gap_w),
            btn_area.y,
            cancel_w,
            1,
        ));

        let btn_style = Style::default().fg(theme.highlight_fg);
        let instructions = Paragraph::new(Line::from(vec![
            Span::styled(PROCEED_LABEL, btn_style),
            Span::raw(BUTTON_GAP),
            Span::styled(CANCEL_LABEL, btn_style),
        ]))
        .alignment(Alignment::Center);

        f.render_widget(instructions, btn_area);
    }

    fn handle_input(
        &mut self,
        key: KeyEvent,
        _app_state: &mut AppState,
        ui_state: &mut UIState,
    ) -> WidgetResult {
        match key.code {
            KeyCode::Esc => {
                ui_state.set_status_message("Action cancelled");
                WidgetResult::Close
            }
            KeyCode::Char('n' | 'N')
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                ui_state.set_status_message("Action cancelled");
                WidgetResult::Close
            }
            KeyCode::Enter => {
                WidgetResult::Action(AppAction::Confirmed(Box::new(self.action.clone())))
            }
            KeyCode::Char('y' | 'Y')
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                WidgetResult::Action(AppAction::Confirmed(Box::new(self.action.clone())))
            }
            _ => WidgetResult::Handled,
        }
    }

    fn handle_mouse(
        &mut self,
        mouse: MouseEvent,
        _app_state: &mut AppState,
        ui_state: &mut UIState,
    ) -> WidgetResult {
        if !matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left)) {
            return WidgetResult::Handled;
        }
        let dialog_area = self.dialog_area.get();
        if dialog_area.width == 0 || dialog_area.height == 0 {
            return WidgetResult::Handled;
        }
        if !widget::rect_contains(dialog_area, mouse.column, mouse.row)
            || widget::rect_contains(self.cancel_area.get(), mouse.column, mouse.row)
        {
            ui_state.set_status_message("Action cancelled");
            return WidgetResult::Close;
        }
        if widget::rect_contains(self.proceed_area.get(), mouse.column, mouse.row) {
            return WidgetResult::Action(AppAction::Confirmed(Box::new(self.action.clone())));
        }
        WidgetResult::Handled
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Theme;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Cell;

    #[test]
    fn test_confirmation_dialog_render_confirm_and_cancel() {
        let mut app_state = AppState::new();
        let mut ui_state = UIState::new(Theme::default());
        let mut dialog =
            ConfirmationDialog::new("Confirm Exit", "Discard unsaved changes?", AppAction::Exit);

        let backend = TestBackend::new(80, 20);
        let mut terminal = Terminal::new(backend).expect("create test terminal");
        terminal
            .draw(|f| {
                dialog.render(f, f.area(), &app_state, &mut ui_state);
            })
            .expect("draw confirmation dialog");

        let rendered: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(Cell::symbol)
            .collect();
        assert!(rendered.contains("Discard unsaved changes?"));

        assert_eq!(
            dialog.handle_input(
                KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE),
                &mut app_state,
                &mut ui_state,
            ),
            WidgetResult::Action(AppAction::Confirmed(Box::new(AppAction::Exit)))
        );

        assert_eq!(
            dialog.handle_input(
                KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL),
                &mut app_state,
                &mut ui_state,
            ),
            WidgetResult::Handled
        );

        assert_eq!(
            dialog.handle_input(
                KeyEvent::new(KeyCode::Char('Y'), KeyModifiers::SHIFT),
                &mut app_state,
                &mut ui_state,
            ),
            WidgetResult::Action(AppAction::Confirmed(Box::new(AppAction::Exit)))
        );

        assert_eq!(
            dialog.handle_input(
                KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
                &mut app_state,
                &mut ui_state,
            ),
            WidgetResult::Close
        );
        assert_eq!(ui_state.status_message.as_deref(), Some("Action cancelled"));
    }

    #[test]
    fn test_confirmation_dialog_wraps_long_message_and_handles_mouse_buttons() {
        let mut app_state = AppState::new();
        let mut ui_state = UIState::new(Theme::default());
        let long_msg =
            "Are you sure you want to overwrite very_long_demo_project_name.regen2000proj?";
        let mut dialog = ConfirmationDialog::new("Confirm Overwrite", long_msg, AppAction::Exit);

        let backend = TestBackend::new(60, 16);
        let mut terminal = Terminal::new(backend).expect("create test terminal");
        terminal
            .draw(|f| {
                dialog.render(f, f.area(), &app_state, &mut ui_state);
            })
            .expect("draw confirmation dialog on 60x16");

        let rendered: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(Cell::symbol)
            .collect();
        assert!(rendered.contains("Are you sure you want to overwrite"));
        assert!(rendered.contains("very_long_demo_project_name.regen2000proj?"));
        assert!(rendered.contains("[Y/Enter: Proceed]"));
        assert!(rendered.contains("[N/Esc: Cancel]"));

        // Click Proceed button.
        let p = dialog.proceed_area.get();
        assert_eq!(
            dialog.handle_mouse(
                MouseEvent {
                    kind: MouseEventKind::Down(MouseButton::Left),
                    column: p.x + 1,
                    row: p.y,
                    modifiers: KeyModifiers::NONE,
                },
                &mut app_state,
                &mut ui_state,
            ),
            WidgetResult::Action(AppAction::Confirmed(Box::new(AppAction::Exit)))
        );

        // Click Cancel button.
        let c = dialog.cancel_area.get();
        assert_eq!(
            dialog.handle_mouse(
                MouseEvent {
                    kind: MouseEventKind::Down(MouseButton::Left),
                    column: c.x + 1,
                    row: c.y,
                    modifiers: KeyModifiers::NONE,
                },
                &mut app_state,
                &mut ui_state,
            ),
            WidgetResult::Close
        );

        // Click outside dialog.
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
