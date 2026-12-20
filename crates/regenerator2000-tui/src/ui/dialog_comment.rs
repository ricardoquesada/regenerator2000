//! Modal dialog for adding or editing line and side comments.

use crate::state::actions::AppAction;
use crate::state::types::CommentKind;
use crate::state::{Addr, AppState, Location};
use crate::ui::widget::{self, Widget, WidgetResult};
use crate::ui_state::UIState;
use crate::utils;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line as TextLine, Span};
use ratatui::widgets::{Clear, Paragraph};
use ratatui_textarea::{CursorMove, DataCursor, TextArea};
use std::cell::Cell;

const SEPARATOR_LEN: usize = 78;

/// Comment flavor edited by [`CommentDialog`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommentType {
    /// Inline comment appended to a single disassembly line.
    Side,
    /// Multi-line block comment rendered above an address.
    Line,
}

/// Modal text-area dialog for creating or editing a line or side comment at a [`Location`].
pub struct CommentDialog {
    /// Text editor widget holding comment lines.
    pub textarea: TextArea<'static>,
    /// Whether the dialog edits a side comment or multi-line header comment.
    pub comment_type: CommentType,
    /// Target memory address owning this comment.
    pub address: Addr,
    /// Canonical [`Location`] owning this comment.
    pub location: Location,
    dialog_area: Cell<Rect>,
}

impl CommentDialog {
    /// Creates a [`CommentDialog`] pre-populated with `current_comment` when non-empty.
    #[must_use]
    pub fn new(
        current_comment: Option<&str>,
        comment_type: CommentType,
        address: Addr,
        location: Location,
    ) -> Self {
        let mut textarea = if let Some(comment) = current_comment {
            let mut t = TextArea::from(comment.lines());
            if comment.is_empty() {
                Self::create_default_textarea(comment_type)
            } else {
                t.move_cursor(CursorMove::Bottom);
                t.move_cursor(CursorMove::End);
                t
            }
        } else {
            Self::create_default_textarea(comment_type)
        };
        textarea.set_cursor_style(Style::default().add_modifier(Modifier::REVERSED));
        textarea.set_cursor_line_style(Style::default());

        Self {
            textarea,
            comment_type,
            address,
            location,
            dialog_area: Cell::new(Rect::default()),
        }
    }

    fn create_default_textarea(comment_type: CommentType) -> TextArea<'static> {
        match comment_type {
            CommentType::Line | CommentType::Side => TextArea::default(),
        }
    }

    /// Insert a separator string.
    /// - If the current line is empty, replace it in-place.
    /// - If the current line has content, move to its end and insert below.
    ///
    /// In both cases the cursor ends up on the line following the separator.
    fn insert_separator(&mut self, sep: &str) {
        let DataCursor(row, _) = self.textarea.cursor();
        let current_line_empty = self.textarea.lines().get(row).is_none_or(String::is_empty);

        if current_line_empty {
            // Replace the empty line: just insert the text here.
            self.textarea.move_cursor(CursorMove::Head);
        } else {
            // Insert on a new line below.
            self.textarea.move_cursor(CursorMove::End);
            self.textarea.insert_newline();
        }
        self.textarea.insert_str(sep);
        // Leave cursor on the next row (create it if needed).
        self.textarea.insert_newline();
    }
}

impl Widget for CommentDialog {
    fn render(&self, f: &mut Frame, area: Rect, _app_state: &AppState, ui_state: &mut UIState) {
        let theme = &ui_state.theme;
        let title = match self.comment_type {
            CommentType::Line => " Enter Line Comment ",
            CommentType::Side => " Enter Side Comment ",
        };

        let block = widget::create_dialog_block(title, theme);

        // Adaptive height (40%, minimum 12 rows) for multi-line comments
        let area = match self.comment_type {
            CommentType::Side => utils::centered_rect_adaptive(70, 40, 0, 3, area),
            CommentType::Line => utils::centered_rect_adaptive(70, 40, 40, 12, area),
        };
        self.dialog_area.set(area);
        ui_state.active_dialog_area = area;
        f.render_widget(Clear, area);

        let inner = block.inner(area);
        f.render_widget(block, area);

        let style = Style::default().fg(theme.highlight_fg);

        if self.comment_type == CommentType::Line {
            // Split inner into textarea + 1-row hint footer.
            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Min(1), Constraint::Length(1)])
                .split(inner);

            // Render `self.textarea` directly without cloning so `ratatui-textarea`
            // records the rendered viewport height for `PageUp` and `PageDown`.
            f.buffer_mut().set_style(chunks[0], style);
            f.render_widget(&self.textarea, chunks[0]);
            ui_state.comment_textarea_area = chunks[0];

            // Render the hint footer.
            let dim = Style::default().add_modifier(Modifier::DIM);
            let sep_style = Style::default()
                .fg(theme.highlight_fg)
                .add_modifier(Modifier::DIM);
            let hint = Paragraph::new(TextLine::from(vec![
                Span::styled(
                    " Enter",
                    Style::default().add_modifier(Modifier::BOLD | Modifier::DIM),
                ),
                Span::styled(":save", dim),
                Span::styled(
                    "  Shift+Enter | Alt+Enter | Ctrl+Enter",
                    Style::default().add_modifier(Modifier::BOLD | Modifier::DIM),
                ),
                Span::styled(":line", dim),
                Span::styled(
                    "  Alt+-",
                    Style::default().add_modifier(Modifier::BOLD | Modifier::DIM),
                ),
                Span::styled(":", dim),
                Span::styled("────", sep_style),
                Span::styled(
                    "  Alt+=",
                    Style::default().add_modifier(Modifier::BOLD | Modifier::DIM),
                ),
                Span::styled(":", dim),
                Span::styled("════", sep_style),
                Span::styled(
                    "  Alt+\\",
                    Style::default().add_modifier(Modifier::BOLD | Modifier::DIM),
                ),
                Span::styled(":", dim),
                Span::styled("-=-=-", sep_style),
            ]));
            f.render_widget(hint, chunks[1]);
        } else {
            // Store the inner textarea area for mouse hit-testing and render `self.textarea` directly.
            f.buffer_mut().set_style(inner, style);
            ui_state.comment_textarea_area = inner;
            f.render_widget(&self.textarea, inner);
        }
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
                match self.comment_type {
                    CommentType::Line => {
                        if key
                            .modifiers
                            // Shift+Enter is the most intuitive, but doesn't work in terminals with tmux.
                            // Alt+Enter is less intuitive but works in more terminals.
                            // CTRL+Enter is a fallback for some terminals, like Alacritty on Windows.
                            // We accept all three.
                            .intersects(
                                KeyModifiers::SHIFT | KeyModifiers::ALT | KeyModifiers::CONTROL,
                            )
                        {
                            self.textarea.insert_newline();
                            WidgetResult::Handled
                        } else {
                            let lines = self.textarea.lines();
                            let full_comment = lines.join("\n");
                            WidgetResult::Action(AppAction::ApplyComment {
                                address: self.address,
                                location: self.location,
                                text: full_comment,
                                kind: CommentKind::Line,
                            })
                        }
                    }
                    // Side comment: Enter submits.
                    CommentType::Side => {
                        let lines = self.textarea.lines();
                        let full_comment = lines.join(" ");
                        WidgetResult::Action(AppAction::ApplyComment {
                            address: self.address,
                            location: self.location,
                            text: full_comment,
                            kind: CommentKind::Side,
                        })
                    }
                }
            }
            // Separator shortcuts (only in multi-line / Line comment mode)
            KeyCode::Char('-') if key.modifiers.contains(KeyModifiers::ALT) => {
                if self.comment_type == CommentType::Line {
                    self.insert_separator(&"-".repeat(SEPARATOR_LEN));
                }
                WidgetResult::Handled
            }
            KeyCode::Char('=') if key.modifiers.contains(KeyModifiers::ALT) => {
                if self.comment_type == CommentType::Line {
                    self.insert_separator(&"=".repeat(SEPARATOR_LEN));
                }
                WidgetResult::Handled
            }
            // Alt+\ : on macOS, Option+\ produces « (U+00AB) directly.
            // Catch both forms.
            KeyCode::Char('\\') if key.modifiers.contains(KeyModifiers::ALT) => {
                if self.comment_type == CommentType::Line {
                    let sep = "-=".repeat(SEPARATOR_LEN / 2);
                    self.insert_separator(&sep);
                }
                WidgetResult::Handled
            }
            KeyCode::Char('\u{00AB}') => {
                // macOS Option+\ produces « (U+00AB) directly
                if self.comment_type == CommentType::Line {
                    let sep = "-=".repeat(SEPARATOR_LEN / 2);
                    self.insert_separator(&sep);
                }
                WidgetResult::Handled
            }
            _ => {
                // Side comments are single-line; line comments allow multiline editing.
                if self.comment_type == CommentType::Side {
                    widget::single_line_textarea_input(&mut self.textarea, key);
                } else {
                    self.textarea.input(key);
                }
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
        match mouse.kind {
            MouseEventKind::ScrollUp => {
                if self.comment_type == CommentType::Line {
                    self.textarea.cancel_selection();
                    self.textarea.move_cursor(CursorMove::Up);
                }
                return WidgetResult::Handled;
            }
            MouseEventKind::ScrollDown => {
                if self.comment_type == CommentType::Line {
                    self.textarea.cancel_selection();
                    self.textarea.move_cursor(CursorMove::Down);
                }
                return WidgetResult::Handled;
            }
            _ => {}
        }

        let is_down = mouse.kind == MouseEventKind::Down(MouseButton::Left);
        let is_drag = mouse.kind == MouseEventKind::Drag(MouseButton::Left);

        if !is_down && !is_drag {
            return WidgetResult::Ignored;
        }

        let dialog_area = self.dialog_area.get();
        if is_down
            && dialog_area.width > 0
            && dialog_area.height > 0
            && !widget::rect_contains(dialog_area, mouse.column, mouse.row)
        {
            ui_state.set_status_message("Ready");
            return WidgetResult::Close;
        }

        let ta_area = ui_state.comment_textarea_area;
        let col = mouse.column;
        let row = mouse.row;

        // Clamp drag coordinates to the textarea bounds so dragging outside
        // the widget still moves the cursor to the nearest edge.
        let clamped_col = col.clamp(ta_area.x, ta_area.x + ta_area.width.saturating_sub(1));
        let clamped_row = row.clamp(ta_area.y, ta_area.y + ta_area.height.saturating_sub(1));

        // For a plain click, only handle it when the cursor is inside the area.
        if is_down && !widget::rect_contains(ta_area, col, row) {
            return WidgetResult::Handled;
        }

        let rel_row = clamped_row.saturating_sub(ta_area.y);
        let rel_col = clamped_col.saturating_sub(ta_area.x);

        if is_down {
            // Cancel any previous selection, position cursor, then begin a new selection.
            self.textarea.cancel_selection();
            self.textarea
                .move_cursor(CursorMove::Jump(rel_row, rel_col));
            self.textarea.start_selection();
        } else {
            // Drag: move cursor to extend the ongoing selection.
            self.textarea
                .move_cursor(CursorMove::Jump(rel_row, rel_col));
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

    #[test]
    fn test_cursor_position_at_end() {
        let comment = "Hello\nWorld";
        let dialog = CommentDialog::new(
            Some(comment),
            CommentType::Side,
            Addr(0x1000),
            Location::Offset(0),
        );
        let cursor = dialog.textarea.cursor();
        // cursor is (row, col)
        // Rows are 0-indexed. Hello is row 0. World is row 1.
        // World has length 5. Cursor should be at (1, 5).
        assert_eq!(cursor, DataCursor(1, 5));
    }

    #[test]
    fn test_cursor_position_single_line() {
        let comment = "Hello";
        let dialog = CommentDialog::new(
            Some(comment),
            CommentType::Side,
            Addr(0x1000),
            Location::Offset(0),
        );
        let cursor = dialog.textarea.cursor();
        assert_eq!(cursor, DataCursor(0, 5));
    }

    #[test]
    fn test_cursor_position_default_line_comment() {
        let dialog = CommentDialog::new(None, CommentType::Line, Addr(0x1000), Location::Offset(0));
        let cursor = dialog.textarea.cursor();
        // Dialog now starts empty; cursor should be at (0, 0).
        assert_eq!(cursor, DataCursor(0, 0));
    }

    #[test]
    fn test_insert_separator_dashes() {
        let mut dialog =
            CommentDialog::new(None, CommentType::Line, Addr(0x1000), Location::Offset(0));
        dialog.insert_separator(&"-".repeat(SEPARATOR_LEN));
        let lines = dialog.textarea.lines();
        // Last line is empty (cursor row). Second-to-last is the separator.
        let sep_line = &lines[lines.len() - 2];
        assert_eq!(sep_line.len(), SEPARATOR_LEN);
        assert!(sep_line.chars().all(|c| c == '-'));
        // Cursor must be on the empty line after the separator.
        assert_eq!(dialog.textarea.cursor().0, lines.len() - 1);
    }

    #[test]
    fn test_insert_separator_equals() {
        let mut dialog =
            CommentDialog::new(None, CommentType::Line, Addr(0x1000), Location::Offset(0));
        dialog.insert_separator(&"=".repeat(SEPARATOR_LEN));
        let lines = dialog.textarea.lines();
        let sep_line = &lines[lines.len() - 2];
        assert_eq!(sep_line.len(), SEPARATOR_LEN);
        assert!(sep_line.chars().all(|c| c == '='));
        assert_eq!(dialog.textarea.cursor().0, lines.len() - 1);
    }

    #[test]
    fn test_comment_dialog_render_records_viewport_for_page_up_and_page_down() {
        let text = (0..25)
            .map(|i| format!("Line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let mut dialog = CommentDialog::new(
            Some(&text),
            CommentType::Line,
            Addr(0x1000),
            Location::Offset(0),
        );
        let mut app_state = AppState::new();
        let mut ui_state = UIState::new(Theme::default());

        let backend = TestBackend::new(80, 24);
        let mut terminal = Terminal::new(backend).expect("creating test terminal should succeed");
        terminal
            .draw(|f| {
                dialog.render(f, f.area(), &app_state, &mut ui_state);
            })
            .expect("drawing CommentDialog should succeed");

        // Cursor starts at the last row (row 24).
        assert_eq!(dialog.textarea.cursor().0, 24);

        // PageUp scrolls up by one viewport page (9 rows in a 12-row Line dialog), not to row 0.
        dialog.handle_input(
            KeyEvent::new(KeyCode::PageUp, KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        let row_after_page_up = dialog.textarea.cursor().0;
        assert!(
            row_after_page_up > 0 && row_after_page_up < 24,
            "Expected PageUp to move by one viewport page, got row {row_after_page_up}"
        );

        // Move to row 0 and verify PageDown scrolls by one viewport page, not straight to row 24.
        dialog.textarea.move_cursor(CursorMove::Top);
        assert_eq!(dialog.textarea.cursor().0, 0);
        dialog.handle_input(
            KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        let row_after_page_down = dialog.textarea.cursor().0;
        assert!(
            row_after_page_down > 0 && row_after_page_down < 24,
            "Expected PageDown to move by one viewport page, got row {row_after_page_down}"
        );
    }

    #[test]
    fn test_comment_dialog_mouse_click_scroll_and_outside_close() {
        let mut dialog = CommentDialog::new(
            Some("Line zero\nLine one\nLine two"),
            CommentType::Line,
            Addr(0x1000),
            Location::Offset(0),
        );
        let mut app_state = AppState::new();
        let mut ui_state = UIState::new(Theme::default());

        let mut terminal = Terminal::new(TestBackend::new(80, 24)).expect("create test terminal");
        terminal
            .draw(|f| dialog.render(f, f.area(), &app_state, &mut ui_state))
            .expect("draw CommentDialog");

        let ta_area = ui_state.comment_textarea_area;
        // Click row 0, col 3 inside textarea.
        assert_eq!(
            dialog.handle_mouse(
                MouseEvent {
                    kind: MouseEventKind::Down(MouseButton::Left),
                    column: ta_area.x + 3,
                    row: ta_area.y,
                    modifiers: KeyModifiers::NONE,
                },
                &mut app_state,
                &mut ui_state,
            ),
            WidgetResult::Handled
        );
        assert_eq!(dialog.textarea.cursor(), DataCursor(0, 3));

        // Scroll down/up moves cursor in Line mode without extending a selection.
        dialog.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::ScrollDown,
                column: ta_area.x,
                row: ta_area.y,
                modifiers: KeyModifiers::NONE,
            },
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.textarea.cursor().0, 1);
        assert!(!dialog.textarea.is_selecting());
        dialog.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::ScrollUp,
                column: ta_area.x,
                row: ta_area.y,
                modifiers: KeyModifiers::NONE,
            },
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.textarea.cursor().0, 0);
        assert!(!dialog.textarea.is_selecting());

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
