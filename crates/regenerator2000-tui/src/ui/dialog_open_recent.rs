//! Modal dialog for reopening a recently accessed project or binary.

use crate::state::AppState;
use crate::ui::dialog_file_browser::FileBrowserDialog;
use crate::ui::widget::{self, Widget, WidgetResult};
use crate::ui_state::UIState;
use crate::utils;
use crossterm::event::{KeyCode, KeyEvent, MouseButton, MouseEvent, MouseEventKind};
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, List, ListItem, Paragraph};
use std::cell::Cell;

/// Modal dialog for selecting and reopening a recently accessed project or binary.
#[derive(Debug, Default)]
pub struct OpenRecentDialog {
    dialog_area: Cell<Rect>,
    list_area: Cell<Rect>,
}

impl OpenRecentDialog {
    /// Creates a new [`OpenRecentDialog`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn move_next(recents_len: usize, ui_state: &mut UIState) {
        if recents_len == 0 {
            return;
        }
        let next = match ui_state.recent_list_state.selected() {
            Some(i) => (i + 1) % recents_len,
            None => 0,
        };
        ui_state.recent_list_state.select(Some(next));
    }

    fn move_previous(recents_len: usize, ui_state: &mut UIState) {
        if recents_len == 0 {
            return;
        }
        let prev = match ui_state.recent_list_state.selected() {
            Some(0) | None => recents_len - 1,
            Some(i) => i - 1,
        };
        ui_state.recent_list_state.select(Some(prev));
    }

    fn open_index(idx: usize, app_state: &mut AppState, ui_state: &mut UIState) -> WidgetResult {
        let Some(path) = app_state.system_config.recent_projects.get(idx).cloned() else {
            return WidgetResult::Handled;
        };
        if let Err(msg) =
            FileBrowserDialog::open_file_or_container(path.clone(), app_state, ui_state)
        {
            ui_state.set_status_message(msg);
            app_state.system_config.remove_recent_project(&path);
            let _ = app_state.system_config.save();
        }
        WidgetResult::Close
    }
}

impl Widget for OpenRecentDialog {
    fn render(&self, f: &mut Frame, area: Rect, app_state: &AppState, ui_state: &mut UIState) {
        let theme = &ui_state.theme;
        let block = widget::create_dialog_block(" Open Recent ", theme);

        let area = utils::centered_rect_adaptive(80, 60, 80, 24, area);

        ui_state.active_dialog_area = area;
        self.dialog_area.set(area);
        f.render_widget(Clear, area);
        f.render_widget(block.clone(), area);

        let inner = block.inner(area);

        let recents = &app_state.system_config.recent_projects;

        if recents.is_empty() {
            self.list_area.set(Rect::default());
            let p = Paragraph::new(
                "No recent projects.\nProjects are automatically saved here when opened.",
            )
            .style(Style::default().fg(theme.menu_disabled_fg))
            .alignment(Alignment::Center);

            let v_layout = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Fill(1),
                    Constraint::Length(2),
                    Constraint::Fill(1),
                ])
                .split(inner);
            f.render_widget(p, v_layout[1]);
        } else {
            let layout = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Min(1), Constraint::Length(1)])
                .split(inner);
            self.list_area.set(layout[0]);

            let items: Vec<ListItem> = recents
                .iter()
                .enumerate()
                .map(|(idx, path)| {
                    let badge = if idx < 9 {
                        format!("[{}] ", idx + 1)
                    } else {
                        "    ".to_string()
                    };
                    let raw_name = path.file_name().unwrap_or_default().to_string_lossy();
                    let name = widget::sanitize_terminal_text(&raw_name).into_owned();
                    let parent_text =
                        path.parent()
                            .filter(|p| !p.as_os_str().is_empty())
                            .map(|p| {
                                let abbr = widget::abbreviate_home(p);
                                format!("  ({})", widget::sanitize_terminal_text(&abbr))
                            });

                    let mut spans = vec![
                        Span::styled(badge, Style::default().fg(theme.comment)),
                        Span::raw(name),
                    ];
                    if let Some(parent) = parent_text {
                        spans.push(Span::styled(parent, Style::default().fg(theme.comment)));
                    }
                    ListItem::new(Line::from(spans))
                })
                .collect();

            let list = List::new(items)
                .highlight_style(
                    Style::default()
                        .bg(theme.menu_selected_bg)
                        .fg(theme.menu_selected_fg)
                        .add_modifier(Modifier::BOLD),
                )
                .highlight_symbol("> ");

            f.render_stateful_widget(list, layout[0], &mut ui_state.recent_list_state);

            let footer =
                Paragraph::new(" 1-9/Enter: open │ ↑↓/jk: select │ Del: remove │ Esc: close")
                    .style(Style::default().fg(theme.comment));
            f.render_widget(footer, layout[1]);
        }
    }

    fn handle_input(
        &mut self,
        key: KeyEvent,
        app_state: &mut AppState,
        ui_state: &mut UIState,
    ) -> WidgetResult {
        let recents_len = app_state.system_config.recent_projects.len();

        match key.code {
            KeyCode::Esc => {
                ui_state.set_status_message("Ready");
                WidgetResult::Close
            }
            KeyCode::Down | KeyCode::Char('j') if key.modifiers.is_empty() => {
                Self::move_next(recents_len, ui_state);
                WidgetResult::Handled
            }
            KeyCode::Up | KeyCode::Char('k') if key.modifiers.is_empty() => {
                Self::move_previous(recents_len, ui_state);
                WidgetResult::Handled
            }
            KeyCode::Home => {
                if recents_len > 0 {
                    ui_state.recent_list_state.select(Some(0));
                }
                WidgetResult::Handled
            }
            KeyCode::End => {
                if recents_len > 0 {
                    ui_state.recent_list_state.select(Some(recents_len - 1));
                }
                WidgetResult::Handled
            }
            KeyCode::PageDown => {
                if recents_len > 0 {
                    let next = ui_state
                        .recent_list_state
                        .selected()
                        .map_or(0, |i| (i + 10).min(recents_len - 1));
                    ui_state.recent_list_state.select(Some(next));
                }
                WidgetResult::Handled
            }
            KeyCode::PageUp => {
                if recents_len > 0 {
                    let prev = ui_state
                        .recent_list_state
                        .selected()
                        .map_or(0, |i| i.saturating_sub(10));
                    ui_state.recent_list_state.select(Some(prev));
                }
                WidgetResult::Handled
            }
            KeyCode::Char(c @ '1'..='9') if key.modifiers.is_empty() => {
                if let Some(idx) = c
                    .to_digit(10)
                    .and_then(|d| d.checked_sub(1))
                    .and_then(|d| usize::try_from(d).ok())
                    && idx < recents_len
                {
                    Self::open_index(idx, app_state, ui_state)
                } else {
                    WidgetResult::Handled
                }
            }
            KeyCode::Delete | KeyCode::Backspace => {
                if let Some(i) = ui_state.recent_list_state.selected()
                    && let Some(path) = app_state.system_config.recent_projects.get(i).cloned()
                {
                    app_state.system_config.remove_recent_project(&path);
                    let _ = app_state.system_config.save();
                    let new_len = app_state.system_config.recent_projects.len();
                    if new_len == 0 {
                        ui_state.recent_list_state.select(None);
                    } else if i >= new_len {
                        ui_state.recent_list_state.select(Some(new_len - 1));
                    }
                    ui_state.set_status_message("Removed from recent projects");
                }
                WidgetResult::Handled
            }
            KeyCode::Enter => {
                if let Some(i) = ui_state.recent_list_state.selected() {
                    Self::open_index(i, app_state, ui_state)
                } else {
                    WidgetResult::Handled
                }
            }
            _ => WidgetResult::Ignored,
        }
    }

    fn handle_mouse(
        &mut self,
        mouse: MouseEvent,
        app_state: &mut AppState,
        ui_state: &mut UIState,
    ) -> WidgetResult {
        let dialog_area = self.dialog_area.get();
        if dialog_area.width == 0 || dialog_area.height == 0 {
            return WidgetResult::Handled;
        }
        let recents_len = app_state.system_config.recent_projects.len();
        match mouse.kind {
            MouseEventKind::ScrollUp => {
                Self::move_previous(recents_len, ui_state);
                WidgetResult::Handled
            }
            MouseEventKind::ScrollDown => {
                Self::move_next(recents_len, ui_state);
                WidgetResult::Handled
            }
            MouseEventKind::Down(MouseButton::Left) => {
                if !widget::rect_contains(dialog_area, mouse.column, mouse.row) {
                    ui_state.set_status_message("Ready");
                    return WidgetResult::Close;
                }
                let list_area = self.list_area.get();
                if widget::rect_contains(list_area, mouse.column, mouse.row) {
                    let rel_row = usize::from(mouse.row.saturating_sub(list_area.y));
                    let clicked_idx = ui_state.recent_list_state.offset().saturating_add(rel_row);
                    if clicked_idx < recents_len {
                        ui_state.recent_list_state.select(Some(clicked_idx));
                        return Self::open_index(clicked_idx, app_state, ui_state);
                    }
                }
                WidgetResult::Handled
            }
            _ => WidgetResult::Handled,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Theme;
    use crossterm::event::KeyModifiers;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Cell as BufferCell;
    use std::env;
    use std::fs;
    use std::path::PathBuf;

    #[test]
    fn test_open_recent_dialog_render_navigation_and_missing_file_prune() {
        let mut app_state = AppState::new();
        let mut ui_state = UIState::new(Theme::default());
        let mut dialog = OpenRecentDialog::new();

        // 1. Empty recents renders placeholder message.
        let backend = TestBackend::new(80, 20);
        let mut terminal = Terminal::new(backend).expect("creating test terminal should succeed");
        terminal
            .draw(|f| {
                dialog.render(f, f.area(), &app_state, &mut ui_state);
            })
            .expect("drawing OpenRecentDialog should succeed");
        let empty_rendered: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(BufferCell::symbol)
            .collect();
        assert!(empty_rendered.contains("No recent projects."));

        // 2. Populated recents wrap on Up/Down/j/k, show parent paths + badges, and prune missing files on Enter.
        let p1 = PathBuf::from("/tmp/dir_a/nonexistent_r2000_1.regen2000proj");
        let p2 = PathBuf::from("/tmp/dir_b/nonexistent_r2000_2.regen2000proj");
        app_state.system_config.recent_projects = vec![p1, p2.clone()];
        ui_state.recent_list_state.select(Some(0));

        terminal
            .draw(|f| {
                dialog.render(f, f.area(), &app_state, &mut ui_state);
            })
            .expect("drawing populated OpenRecentDialog should succeed");
        let pop_rendered: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(BufferCell::symbol)
            .collect();
        assert!(pop_rendered.contains("[1] nonexistent_r2000_1.regen2000proj  (/tmp/dir_a)"));
        assert!(pop_rendered.contains("1-9/Enter: open"));

        dialog.handle_input(
            KeyEvent::new(KeyCode::Char('k'), KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(ui_state.recent_list_state.selected(), Some(1));

        dialog.handle_input(
            KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(ui_state.recent_list_state.selected(), Some(0));

        assert_eq!(
            dialog.handle_input(
                KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
                &mut app_state,
                &mut ui_state,
            ),
            WidgetResult::Close
        );
        assert_eq!(app_state.system_config.recent_projects, vec![p2]);

        // 3. Opening a T64 container from recent_projects via '1' hotkey pushes ContainerPickerDialog.
        let mut t64_bytes = vec![0u8; 98];
        t64_bytes[..20].copy_from_slice(b"C64S tape image file");
        t64_bytes[32..34].copy_from_slice(&1u16.to_le_bytes()); // version
        t64_bytes[34..36].copy_from_slice(&1u16.to_le_bytes()); // max entries
        t64_bytes[36..38].copy_from_slice(&1u16.to_le_bytes()); // used entries
        t64_bytes[64] = 1; // normal tape file
        t64_bytes[65] = 0x82; // PRG
        t64_bytes[66..68].copy_from_slice(&0x0801u16.to_le_bytes());
        t64_bytes[68..70].copy_from_slice(&0x0803u16.to_le_bytes());
        t64_bytes[72..76].copy_from_slice(&96u32.to_le_bytes());
        t64_bytes[80..96].copy_from_slice(b"DEMO            ");
        t64_bytes[96..98].copy_from_slice(&[0xEA, 0x60]);

        let tmp_t64 = env::temp_dir().join("r2000_open_recent_test.t64");
        fs::write(&tmp_t64, &t64_bytes).expect("writing temporary T64 fixture should succeed");
        app_state.system_config.recent_projects = vec![tmp_t64.clone()];
        ui_state.recent_list_state.select(Some(0));
        ui_state.active_dialog = None;

        assert_eq!(
            dialog.handle_input(
                KeyEvent::new(KeyCode::Char('1'), KeyModifiers::NONE),
                &mut app_state,
                &mut ui_state,
            ),
            WidgetResult::Close
        );
        assert!(
            ui_state.active_dialog.is_some(),
            "Expected ContainerPickerDialog to be pushed when opening T64 from OpenRecentDialog"
        );

        // 4. Delete key removes the selected entry manually.
        app_state.system_config.recent_projects =
            vec![PathBuf::from("/tmp/a.prg"), PathBuf::from("/tmp/b.prg")];
        ui_state.recent_list_state.select(Some(0));
        dialog.handle_input(
            KeyEvent::new(KeyCode::Delete, KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(
            app_state.system_config.recent_projects,
            vec![PathBuf::from("/tmp/b.prg")]
        );
        assert_eq!(ui_state.recent_list_state.selected(), Some(0));

        // 5. Mouse click outside closes dialog.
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

        let _ = fs::remove_file(&tmp_t64);
    }
}
