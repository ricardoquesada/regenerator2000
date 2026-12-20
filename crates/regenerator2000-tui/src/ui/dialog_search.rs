//! Modal dialog for entering a disassembly search query and toggling [`SearchFilters`].

use crate::state::AppState;
use crate::state::actions::AppAction;
// Re-export SearchFilters so existing `use crate::ui::dialog_search::SearchFilters` paths
// continue to work.
use crate::state::search;
pub use crate::state::search::SearchFilters;
use crate::ui::widget::{self, Widget, WidgetResult};
use crate::ui_state::UIState;
use crate::utils;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};
use ratatui_textarea::{CursorMove, TextArea};
use std::cell::Cell;

/// Modal dialog for text/regex search queries and [`SearchFilters`] toggles.
pub struct SearchDialog {
    /// Single-line text editor holding the active search query.
    pub textarea: TextArea<'static>,
    /// Whether keyboard focus is currently on the filter checklist rather than the query field.
    pub editing_filters: bool,
    /// Highlighted filter row index when [`Self::editing_filters`] is active.
    pub selected_filter: usize,
    /// Active search filter flags (labels, comments, instructions, hex bytes, text, regex).
    pub filters: SearchFilters,
    /// Holds a regex error message when [`SearchFilters::use_regex`] is `true`
    /// and the current query is not a valid regular expression.
    pub regex_error: Option<String>,
    dialog_area: Cell<Rect>,
    input_area: Cell<Rect>,
    filter_area: Cell<Rect>,
}

impl SearchDialog {
    /// Creates a [`SearchDialog`] pre-filled with `initial_query` and `filters`.
    #[must_use]
    pub fn new(initial_query: impl AsRef<str>, filters: SearchFilters) -> Self {
        let initial_query = initial_query.as_ref();
        let mut textarea = TextArea::default();
        if !initial_query.is_empty() {
            textarea.insert_str(initial_query);
            textarea.move_cursor(CursorMove::End);
        }
        Self {
            textarea,
            editing_filters: false,
            selected_filter: 0,
            filters,
            regex_error: None,
            dialog_area: Cell::new(Rect::default()),
            input_area: Cell::new(Rect::default()),
            filter_area: Cell::new(Rect::default()),
        }
    }

    /// Return the current search input text.
    #[must_use]
    fn input_text(&self) -> String {
        self.textarea.lines().join("")
    }

    /// Validate the current input as a regex and update [`Self::regex_error`].
    /// Clears the error when regex mode is off or the pattern is valid.
    fn validate_regex(&mut self) {
        let input = self.input_text();
        if self.filters.use_regex && !input.is_empty() {
            match search::compile_regex(&input) {
                Ok(_) => self.regex_error = None,
                Err(e) => self.regex_error = Some(e.to_string()),
            }
        } else {
            self.regex_error = None;
        }
    }
}

const FILTER_COUNT: usize = 6;

// Each entry: (label_text, shortcut_char, shortcut_position_in_label)
const FILTER_INFO: [(&str, char, usize); FILTER_COUNT] = [
    ("Labels", 'l', 0),
    ("Comments", 'c', 0),
    ("Instructions", 'i', 0),
    ("Hex bytes", 'h', 0),
    ("Text (PETSCII, Screencode)", 't', 0),
    ("Regex mode", 'r', 0),
];

impl Widget for SearchDialog {
    fn render(&self, f: &mut Frame, area: Rect, _app_state: &AppState, ui_state: &mut UIState) {
        let theme = &ui_state.theme;

        // Create a proper centered modal dialog
        // Height: 2 (border) + 3 (input w/ border) + 1 (filters label) + 6 (filters) + 1 (error hint) + 1 (help) = 14
        let dialog_area = utils::centered_rect_adaptive(50, 72, 50, 14, area);
        self.dialog_area.set(dialog_area);
        ui_state.active_dialog_area = dialog_area;

        if dialog_area.is_empty() {
            self.input_area.set(Rect::default());
            self.filter_area.set(Rect::default());
            return;
        }

        f.render_widget(Clear, dialog_area);

        let block = widget::create_dialog_block(" Search ", theme);
        f.render_widget(block.clone(), dialog_area);

        let inner = block.inner(dialog_area);
        if inner.is_empty() {
            self.input_area.set(Rect::default());
            self.filter_area.set(Rect::default());
            return;
        }

        let filter_rows = FILTER_COUNT as u16;
        let layout = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(3),           // search input (with border)
                Constraint::Length(1),           // filters label / separator
                Constraint::Length(filter_rows), // filter checkboxes
                Constraint::Length(1),           // regex error hint
                Constraint::Length(1),           // help text
            ])
            .split(inner);

        let input_area = layout[0].intersection(inner);
        let label_area = layout[1].intersection(inner);
        let filter_area = Rect::new(
            inner.x.saturating_add(2),
            layout[2].y,
            inner.width.saturating_sub(4),
            layout[2].height.min(filter_rows),
        )
        .intersection(inner);
        self.input_area.set(input_area);
        self.filter_area.set(filter_area);
        let error_area = layout[3].intersection(inner);
        let help_area = layout[4].intersection(inner);

        // Search input using TextArea with a bordered sub-block
        let is_input_focused = !self.editing_filters;
        let input_border_style = if is_input_focused {
            Style::default().fg(theme.highlight_fg)
        } else {
            Style::default().fg(theme.dialog_border)
        };

        let mut textarea = self.textarea.clone();
        textarea.set_block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(input_border_style)
                .style(Style::default().bg(theme.highlight_bg)),
        );

        let input_style = if is_input_focused {
            Style::default()
                .fg(theme.highlight_fg)
                .bg(theme.highlight_bg)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(theme.dialog_fg).bg(theme.highlight_bg)
        };
        textarea.set_style(input_style);

        if is_input_focused {
            textarea.set_cursor_style(Style::default().add_modifier(Modifier::REVERSED));
        } else {
            textarea.set_cursor_style(Style::default().fg(theme.dialog_fg));
        }
        textarea.set_cursor_line_style(Style::default());

        if input_area.width >= 3 && input_area.height >= 3 {
            f.render_widget(&textarea, input_area);
        }

        // Filters section label with separator
        if !label_area.is_empty() {
            let label_style = Style::default()
                .fg(theme.dialog_fg)
                .add_modifier(Modifier::DIM);
            let separator_width = inner.width.saturating_sub(11) as usize; // " Filters " + padding
            let label_line = Line::from(vec![
                Span::styled(" Filters ", label_style),
                Span::styled(
                    "─".repeat(separator_width),
                    Style::default()
                        .fg(theme.dialog_border)
                        .add_modifier(Modifier::DIM),
                ),
            ]);
            f.render_widget(Paragraph::new(label_line), label_area);
        }

        // Render filter checkboxes vertically
        let filter_values = self.filters.as_array();
        for (i, (label, shortcut_char, shortcut_pos)) in FILTER_INFO.iter().enumerate() {
            let row_rect = Rect::new(
                filter_area.x,
                filter_area.y.saturating_add(i as u16),
                filter_area.width,
                1,
            )
            .intersection(filter_area);
            if row_rect.is_empty() {
                break;
            }

            let check = if filter_values[i] { "[X]" } else { "[ ]" };
            let is_selected = self.editing_filters && self.selected_filter == i;

            // Build spans with the shortcut letter underlined
            let base_style = if is_selected {
                Style::default()
                    .fg(theme.highlight_fg)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.dialog_fg)
            };
            let shortcut_style = base_style.add_modifier(Modifier::UNDERLINED);

            // Split the label around the shortcut character
            let before = &label[..*shortcut_pos];
            let sc = &shortcut_char.to_uppercase().to_string();
            let after = &label[shortcut_pos + shortcut_char.len_utf8()..];

            let line = Line::from(vec![
                Span::styled(format!("{check} "), base_style),
                Span::styled(before.to_string(), base_style),
                Span::styled(sc.clone(), shortcut_style),
                Span::styled(after.to_string(), base_style),
            ]);
            f.render_widget(Paragraph::new(line), row_rect);
        }

        if !help_area.is_empty() {
            let help = Paragraph::new(
                " Tab: filters │ Space/Alt+Key: toggle │ Enter/Shift+Enter: next/prev",
            )
            .style(Style::default().fg(theme.comment));
            f.render_widget(help, help_area);
        }

        // Regex error hint (shown when use_regex is on and pattern is invalid)
        if !error_area.is_empty()
            && let Some(err) = &self.regex_error
        {
            let truncated = if err.chars().count() > 60 {
                let prefix: String = err.chars().take(57).collect();
                format!(" [!] {prefix}…")
            } else {
                format!(" [!] {err}")
            };
            f.render_widget(
                Paragraph::new(truncated).style(Style::default().fg(Color::LightRed)),
                error_area,
            );
        }
    }

    fn handle_input(
        &mut self,
        key: KeyEvent,
        _app_state: &mut AppState,
        ui_state: &mut UIState,
    ) -> WidgetResult {
        // Alt+key shortcuts work in both input and filter mode
        if key.modifiers.contains(KeyModifiers::ALT)
            && let KeyCode::Char(c) = key.code
        {
            match c.to_ascii_lowercase() {
                'a' => {
                    self.filters.set_all();
                    self.validate_regex();
                    return WidgetResult::Handled;
                }
                'n' => {
                    self.filters.set_none();
                    self.validate_regex();
                    return WidgetResult::Handled;
                }
                lower => {
                    for (i, (_, shortcut_char, _)) in FILTER_INFO.iter().enumerate() {
                        if lower == *shortcut_char {
                            self.filters.toggle(i);
                            self.validate_regex();
                            return WidgetResult::Handled;
                        }
                    }
                }
            }
        }

        match key.code {
            KeyCode::Esc => {
                ui_state.set_status_message("Ready");
                WidgetResult::Close
            }
            KeyCode::Enter => {
                // Persist the query and filters into `UIState` and dispatch `FindNext`/`FindPrevious`
                // so `Core` (`navigation_handler::perform_search`) acts as the single source of
                // truth for search execution (including collapsed blocks) and closes this dialog.
                ui_state.last_search_query = self.input_text();
                ui_state.search_filters = self.filters.clone();
                if key.modifiers.contains(KeyModifiers::SHIFT) {
                    WidgetResult::Action(AppAction::FindPrevious)
                } else {
                    WidgetResult::Action(AppAction::FindNext)
                }
            }
            KeyCode::Tab | KeyCode::BackTab => {
                self.editing_filters = !self.editing_filters;
                WidgetResult::Handled
            }
            _ if self.editing_filters => {
                let no_ctrl_alt = !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
                match key.code {
                    KeyCode::Up | KeyCode::Left => {
                        if self.selected_filter == 0 {
                            self.selected_filter = FILTER_COUNT - 1;
                        } else {
                            self.selected_filter -= 1;
                        }
                    }
                    KeyCode::Char('k' | 'h') if no_ctrl_alt => {
                        if self.selected_filter == 0 {
                            self.selected_filter = FILTER_COUNT - 1;
                        } else {
                            self.selected_filter -= 1;
                        }
                    }
                    KeyCode::Down | KeyCode::Right => {
                        self.selected_filter = (self.selected_filter + 1) % FILTER_COUNT;
                    }
                    KeyCode::Char('j' | 'l') if no_ctrl_alt => {
                        self.selected_filter = (self.selected_filter + 1) % FILTER_COUNT;
                    }
                    KeyCode::Char(' ') => {
                        self.filters.toggle(self.selected_filter);
                        // Re-validate when toggling regex mode (index 5).
                        if self.selected_filter == 5 {
                            self.validate_regex();
                        }
                    }
                    _ => {}
                }
                WidgetResult::Handled
            }
            // Delegate all other keys to the TextArea (handles cursor movement,
            // home/end, backspace, delete, character input, etc.)
            _ => {
                widget::single_line_textarea_input(&mut self.textarea, key);
                self.validate_regex();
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
        let dialog_area = self.dialog_area.get();
        if !matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left)) || dialog_area.width == 0
        {
            return WidgetResult::Handled;
        }
        if !widget::rect_contains(dialog_area, mouse.column, mouse.row) {
            ui_state.set_status_message("Ready");
            return WidgetResult::Close;
        }
        if widget::rect_contains(self.input_area.get(), mouse.column, mouse.row) {
            self.editing_filters = false;
            return WidgetResult::Handled;
        }
        let filter_area = self.filter_area.get();
        if widget::rect_contains(filter_area, mouse.column, mouse.row) {
            let row = usize::from(mouse.row.saturating_sub(filter_area.y));
            if row < FILTER_COUNT {
                self.editing_filters = true;
                self.selected_filter = row;
                self.filters.toggle(row);
                self.validate_regex();
            }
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
    fn test_search_dialog_multibyte_regex_error_render_does_not_panic() {
        let filters = SearchFilters {
            use_regex: true,
            ..Default::default()
        };
        let mut dialog = SearchDialog::new("[unclosed_♠".repeat(6), filters);
        dialog.validate_regex();
        assert!(dialog.regex_error.is_some());

        let app_state = AppState::new();
        let mut ui_state = UIState::new(Theme::default());
        let backend = TestBackend::new(80, 24);
        let mut terminal = Terminal::new(backend).expect("creating test terminal should succeed");

        terminal
            .draw(|f| {
                let area = f.area();
                dialog.render(f, area, &app_state, &mut ui_state);
            })
            .expect("drawing SearchDialog should succeed");
    }

    #[test]
    fn test_search_dialog_alt_shortcuts_validate_regex() {
        let filters = SearchFilters::default();
        let mut dialog = SearchDialog::new("[unclosed", filters);
        let mut app_state = AppState::new();
        let mut ui_state = UIState::new(Theme::default());

        assert!(dialog.regex_error.is_none());

        // Alt+R enables regex mode and validates the current input.
        dialog.handle_input(
            KeyEvent::new(KeyCode::Char('r'), KeyModifiers::ALT),
            &mut app_state,
            &mut ui_state,
        );
        assert!(dialog.filters.use_regex);
        assert!(dialog.regex_error.is_some());

        // Alt+R disables regex mode and clears the regex error.
        dialog.handle_input(
            KeyEvent::new(KeyCode::Char('r'), KeyModifiers::ALT),
            &mut app_state,
            &mut ui_state,
        );
        assert!(!dialog.filters.use_regex);
        assert!(dialog.regex_error.is_none());

        // Alt+R re-enables regex mode and re-validates.
        dialog.handle_input(
            KeyEvent::new(KeyCode::Char('r'), KeyModifiers::ALT),
            &mut app_state,
            &mut ui_state,
        );
        assert!(dialog.filters.use_regex);
        assert!(dialog.regex_error.is_some());
    }

    #[test]
    fn test_search_dialog_uppercase_alt_shift_enter_vim_and_mouse() {
        let mut dialog = SearchDialog::new("lda", SearchFilters::default());
        let mut app_state = AppState::new();
        let mut ui_state = UIState::new(Theme::default());

        // Uppercase Alt+R toggles regex mode case-insensitively.
        dialog.handle_input(
            KeyEvent::new(KeyCode::Char('R'), KeyModifiers::ALT | KeyModifiers::SHIFT),
            &mut app_state,
            &mut ui_state,
        );
        assert!(dialog.filters.use_regex);

        // Shift+Enter triggers FindPrevious.
        assert_eq!(
            dialog.handle_input(
                KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT),
                &mut app_state,
                &mut ui_state,
            ),
            WidgetResult::Action(AppAction::FindPrevious)
        );

        // Vim j/k in filter mode.
        dialog.editing_filters = true;
        dialog.handle_input(
            KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.selected_filter, 1);
        dialog.handle_input(
            KeyEvent::new(KeyCode::Char('k'), KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.selected_filter, 0);

        // Mouse click on filter row toggles it and outside click closes.
        let backend = TestBackend::new(90, 24);
        let mut terminal = Terminal::new(backend).expect("creating test terminal should succeed");
        terminal
            .draw(|f| {
                dialog.render(f, f.area(), &app_state, &mut ui_state);
            })
            .expect("drawing SearchDialog should succeed");

        let f_area = dialog.filter_area.get();
        let orig_labels = dialog.filters.labels;
        dialog.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: f_area.x + 1,
                row: f_area.y,
                modifiers: KeyModifiers::NONE,
            },
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.filters.labels, !orig_labels);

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
