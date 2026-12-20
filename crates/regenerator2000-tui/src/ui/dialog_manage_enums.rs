//! Modal dialog for browsing, creating, editing, copying, and deleting enum definitions.

use super::dialog_edit_enum::{EditEnumDialog, EnumScope};
use crate::ui::dialog_confirmation::ConfirmationDialog;
use crate::ui::widget::{self, ClickTracker, Widget, WidgetResult};
use crate::ui_state::{AppAction, UIState};
use crate::utils;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph};
use regenerator2000_core::state::AppState;
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;

/// Modal dialog for browsing, creating, editing, copying, and deleting enum definitions.
pub struct ManageEnumsDialog {
    active_tab: usize, // 0 = Project, 1 = Global, 2 = System
    project_enums: Vec<String>,
    global_enums: Vec<String>,
    system_enums: Vec<String>,
    usage_counts: BTreeMap<String, usize>,
    list_state: RefCell<ListState>,
    sub_dialog: Option<Box<dyn Widget>>,
    dialog_area: Cell<Rect>,
    tab_areas: Cell<[Rect; 3]>,
    list_area: Cell<Rect>,
    last_click: ClickTracker<usize>,
}

impl ManageEnumsDialog {
    /// Creates a new [`ManageEnumsDialog`] populated from `app_state`.
    #[must_use]
    pub fn new(app_state: &AppState) -> Self {
        let mut dialog = Self {
            active_tab: 0,
            project_enums: Vec::new(),
            global_enums: Vec::new(),
            system_enums: Vec::new(),
            usage_counts: BTreeMap::new(),
            list_state: RefCell::new(ListState::default()),
            sub_dialog: None,
            dialog_area: Cell::new(Rect::default()),
            tab_areas: Cell::new([Rect::default(); 3]),
            list_area: Cell::new(Rect::default()),
            last_click: ClickTracker::new(),
        };
        dialog.recalculate_lists(app_state);
        if !dialog.project_enums.is_empty() {
            dialog.list_state.borrow_mut().select(Some(0));
        }
        dialog
    }

    fn recalculate_lists(&mut self, app_state: &AppState) {
        self.project_enums = app_state.enums.keys().cloned().collect();
        self.global_enums = app_state.user_global_enums.keys().cloned().collect();
        self.system_enums = app_state.builtin_enums.keys().cloned().collect();

        self.usage_counts.clear();
        for (_, entry) in app_state.annotations.iter() {
            if let Some(enum_name) = &entry.enum_usage {
                *self.usage_counts.entry(enum_name.clone()).or_insert(0) += 1;
            }
        }

        let current_len = self.active_list_len();
        let mut list_state = self.list_state.borrow_mut();
        if let Some(selected) = list_state.selected() {
            if selected >= current_len {
                list_state.select(if current_len > 0 {
                    Some(current_len - 1)
                } else {
                    None
                });
            }
        } else if current_len > 0 {
            list_state.select(Some(0));
        }
    }

    fn active_list_len(&self) -> usize {
        match self.active_tab {
            0 => self.project_enums.len(),
            1 => self.global_enums.len(),
            2 => self.system_enums.len(),
            _ => 0,
        }
    }

    fn selected_enum_name(&self) -> Option<&str> {
        let selected = self.list_state.borrow().selected()?;
        match self.active_tab {
            0 => self.project_enums.get(selected).map(String::as_str),
            1 => self.global_enums.get(selected).map(String::as_str),
            2 => self.system_enums.get(selected).map(String::as_str),
            _ => None,
        }
    }

    fn switch_tab(&mut self, tab_idx: usize) {
        self.active_tab = tab_idx;
        let len = self.active_list_len();
        let mut list_state = self.list_state.borrow_mut();
        *list_state.offset_mut() = 0;
        if len > 0 {
            list_state.select(Some(0));
        } else {
            list_state.select(None);
        }
    }

    fn move_up(&mut self) {
        let len = self.active_list_len();
        if len > 0 {
            let mut list_state = self.list_state.borrow_mut();
            let selected = list_state.selected().unwrap_or(0);
            if selected > 0 {
                list_state.select(Some(selected - 1));
            }
        }
    }

    fn move_down(&mut self) {
        let len = self.active_list_len();
        if len > 0 {
            let mut list_state = self.list_state.borrow_mut();
            let selected = list_state.selected().unwrap_or(0);
            if selected + 1 < len {
                list_state.select(Some(selected + 1));
            }
        }
    }

    fn open_edit_selected(&mut self, app_state: &AppState) {
        if self.active_tab >= 2 {
            return;
        }
        if let Some(name) = self.selected_enum_name() {
            let enum_def = if self.active_tab == 0 {
                app_state.enums.get(name).cloned()
            } else {
                app_state.user_global_enums.get(name).cloned()
            };
            if let Some(def) = enum_def {
                let scope = if self.active_tab == 1 {
                    EnumScope::Global
                } else {
                    EnumScope::Project
                };
                self.sub_dialog = Some(Box::new(EditEnumDialog::new(Some(def), scope)));
            }
        }
    }
}

impl Widget for ManageEnumsDialog {
    fn render(&self, f: &mut Frame, area: Rect, app_state: &AppState, ui_state: &mut UIState) {
        // 1. If a sub-dialog modal is active (like Add/Edit modal), delegate rendering to it
        if let Some(sub) = &self.sub_dialog {
            // We still render the background list dialog
            self.render_background(f, area, app_state, ui_state);
            sub.render(f, area, app_state, ui_state);
            return;
        }

        self.render_background(f, area, app_state, ui_state);
    }

    fn refresh(&mut self, app_state: &AppState) {
        self.recalculate_lists(app_state);
    }

    fn handle_input(
        &mut self,
        key: KeyEvent,
        app_state: &mut AppState,
        ui_state: &mut UIState,
    ) -> WidgetResult {
        // 2. Delegate inputs to sub-dialog if active
        if let Some(sub) = &mut self.sub_dialog {
            let res = sub.handle_input(key, app_state, ui_state);
            match res {
                WidgetResult::Close => {
                    self.sub_dialog = None;
                    self.recalculate_lists(app_state);
                    return WidgetResult::Handled;
                }
                WidgetResult::Action(action) => {
                    self.sub_dialog = None;
                    return WidgetResult::Action(action);
                }
                WidgetResult::Handled => return WidgetResult::Handled,
                WidgetResult::Ignored => return WidgetResult::Ignored,
            }
        }

        match key.code {
            KeyCode::Esc => {
                ui_state.set_status_message("Ready");
                WidgetResult::Close
            }
            KeyCode::Char('1') if key.modifiers.is_empty() => {
                self.switch_tab(0);
                WidgetResult::Handled
            }
            KeyCode::Char('2') if key.modifiers.is_empty() => {
                self.switch_tab(1);
                WidgetResult::Handled
            }
            KeyCode::Char('3') if key.modifiers.is_empty() => {
                self.switch_tab(2);
                WidgetResult::Handled
            }
            KeyCode::Tab => {
                self.switch_tab((self.active_tab + 1) % 3);
                WidgetResult::Handled
            }
            KeyCode::Up | KeyCode::Char('k') if key.modifiers == KeyModifiers::empty() => {
                self.move_up();
                WidgetResult::Handled
            }
            KeyCode::Down | KeyCode::Char('j') if key.modifiers == KeyModifiers::empty() => {
                self.move_down();
                WidgetResult::Handled
            }
            // Add/Create Enum
            KeyCode::Char('a') if self.active_tab < 2 && key.modifiers.is_empty() => {
                let scope = if self.active_tab == 1 {
                    EnumScope::Global
                } else {
                    EnumScope::Project
                };
                self.sub_dialog = Some(Box::new(EditEnumDialog::new(None, scope)));
                WidgetResult::Handled
            }
            // Edit Enum
            KeyCode::Char('e') if self.active_tab < 2 && key.modifiers.is_empty() => {
                self.open_edit_selected(app_state);
                WidgetResult::Handled
            }
            KeyCode::Enter if self.active_tab < 2 => {
                self.open_edit_selected(app_state);
                WidgetResult::Handled
            }
            // Copy System/Global to Project
            KeyCode::Char('c') if self.active_tab > 0 && key.modifiers.is_empty() => {
                if let Some(name) = self.selected_enum_name() {
                    let source_def = if self.active_tab == 1 {
                        app_state.user_global_enums.get(name).cloned()
                    } else {
                        app_state.builtin_enums.get(name).cloned()
                    };

                    if let Some(def) = source_def {
                        // Verify that it doesn't clash in Project pool
                        if app_state.enums.contains_key(&def.name) {
                            ui_state.set_status_message(format!(
                                "Error: Enum '{}' already exists in Project Enums.",
                                def.name
                            ));
                        } else {
                            // Dispatch Action to save project enum definition
                            return WidgetResult::Action(AppAction::ApplyEnumDefinition {
                                name: def.name.clone(),
                                definition: Some(def),
                                rename_from: None,
                            });
                        }
                    }
                }
                WidgetResult::Handled
            }
            // Delete Enum
            KeyCode::Char('d') if self.active_tab < 2 && key.modifiers.is_empty() => {
                if let Some(name) = self.selected_enum_name() {
                    let name_str = name.to_string();
                    let is_global = self.active_tab == 1;

                    // Check precomputed usage count
                    let usage_count = self.usage_counts.get(&name_str).copied().unwrap_or(0);

                    let mut warning_msg = String::new();
                    if usage_count > 0 {
                        warning_msg = format!(
                            "Warning: Enum is applied at {usage_count} addresses. Reverts to raw hex. "
                        );
                    }

                    let confirm_action = if is_global {
                        AppAction::ApplyGlobalEnumDefinition {
                            name: name_str.clone(),
                            definition: None,
                            rename_from: None,
                        }
                    } else {
                        AppAction::ApplyEnumDefinition {
                            name: name_str.clone(),
                            definition: None,
                            rename_from: None,
                        }
                    };

                    self.sub_dialog = Some(Box::new(ConfirmationDialog::new(
                        "Delete Enum",
                        format!("{warning_msg}Delete enum '{name_str}'?"),
                        confirm_action,
                    )));
                }
                WidgetResult::Handled
            }
            KeyCode::Delete if self.active_tab < 2 => {
                if let Some(name) = self.selected_enum_name() {
                    let name_str = name.to_string();
                    let is_global = self.active_tab == 1;

                    // Check precomputed usage count
                    let usage_count = self.usage_counts.get(&name_str).copied().unwrap_or(0);

                    let mut warning_msg = String::new();
                    if usage_count > 0 {
                        warning_msg = format!(
                            "Warning: Enum is applied at {usage_count} addresses. Reverts to raw hex. "
                        );
                    }

                    let confirm_action = if is_global {
                        AppAction::ApplyGlobalEnumDefinition {
                            name: name_str.clone(),
                            definition: None,
                            rename_from: None,
                        }
                    } else {
                        AppAction::ApplyEnumDefinition {
                            name: name_str.clone(),
                            definition: None,
                            rename_from: None,
                        }
                    };

                    let title = if is_global {
                        "Delete Global Enum"
                    } else {
                        "Delete Project Enum"
                    };
                    let message =
                        format!("{warning_msg}Are you sure you want to delete enum '{name_str}'?");

                    // Push standard confirmation dialog
                    self.sub_dialog = Some(Box::new(ConfirmationDialog::new(
                        title,
                        message,
                        confirm_action,
                    )));
                }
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
        if let Some(sub) = &mut self.sub_dialog {
            let res = sub.handle_mouse(mouse, app_state, ui_state);
            match res {
                WidgetResult::Close => {
                    self.sub_dialog = None;
                    self.recalculate_lists(app_state);
                    return WidgetResult::Handled;
                }
                WidgetResult::Action(action) => {
                    self.sub_dialog = None;
                    return WidgetResult::Action(action);
                }
                WidgetResult::Handled | WidgetResult::Ignored => return WidgetResult::Handled,
            }
        }

        let dialog_area = self.dialog_area.get();
        if dialog_area.width == 0 || dialog_area.height == 0 {
            return WidgetResult::Handled;
        }

        match mouse.kind {
            MouseEventKind::ScrollUp => {
                self.last_click.clear();
                self.move_up();
                WidgetResult::Handled
            }
            MouseEventKind::ScrollDown => {
                self.last_click.clear();
                self.move_down();
                WidgetResult::Handled
            }
            MouseEventKind::Down(MouseButton::Left) => {
                if !widget::rect_contains(dialog_area, mouse.column, mouse.row) {
                    self.last_click.clear();
                    ui_state.set_status_message("Ready");
                    return WidgetResult::Close;
                }
                for (tab_idx, rect) in self.tab_areas.get().iter().enumerate() {
                    if widget::rect_contains(*rect, mouse.column, mouse.row) {
                        self.last_click.clear();
                        self.switch_tab(tab_idx);
                        return WidgetResult::Handled;
                    }
                }
                let list_area = self.list_area.get();
                if widget::rect_contains(list_area, mouse.column, mouse.row) {
                    let clicked_idx = self
                        .list_state
                        .borrow()
                        .offset()
                        .saturating_add(usize::from(mouse.row.saturating_sub(list_area.y)));
                    if clicked_idx < self.active_list_len() {
                        self.list_state.borrow_mut().select(Some(clicked_idx));
                        if self.last_click.register(clicked_idx) && self.active_tab < 2 {
                            self.open_edit_selected(app_state);
                        }
                    }
                }
                WidgetResult::Handled
            }
            _ => WidgetResult::Handled,
        }
    }

    fn handle_close_click(&mut self) -> WidgetResult {
        widget::handle_sub_dialog_close(&mut self.sub_dialog)
    }
}

impl ManageEnumsDialog {
    fn render_background(
        &self,
        f: &mut Frame,
        area: Rect,
        app_state: &AppState,
        ui_state: &mut UIState,
    ) {
        let theme = &ui_state.theme;
        let block = widget::create_dialog_block(" Manage Enums ", theme);

        // Center the dialog box nicely
        let area = utils::centered_rect_adaptive(65, 60, 0, 20, area);
        self.dialog_area.set(area);
        ui_state.active_dialog_area = area;

        f.render_widget(Clear, area);
        f.render_widget(block.clone(), area);

        let inner = block.inner(area);

        // Layout: Vertical split: Tabs, main area, helper keys
        let layout = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(3), // Tabs header
                Constraint::Min(0),    // Main lists content
                Constraint::Length(1), // Helper keys
            ])
            .split(inner);

        let tabs_area = layout[0];
        let main_area = layout[1];
        let helpers_area = layout[2];

        // 1. Render Tabs
        let tab_titles = vec![
            format!(" [1] Project Enums ({}) ", self.project_enums.len()),
            format!(" [2] Global Enums ({}) ", self.global_enums.len()),
            format!(" [3] System Enums ({}) ", self.system_enums.len()),
        ];

        let mut spans = Vec::new();
        let mut tab_rects = [Rect::default(); 3];
        let mut cur_x = tabs_area.x;
        let tab_h = u16::from(tabs_area.height > 1);
        for (i, title) in tab_titles.into_iter().enumerate() {
            if i > 0 {
                spans.push(Span::styled("  ", Style::default()));
                cur_x = cur_x.saturating_add(2);
            }
            let w = u16::try_from(title.chars().count()).unwrap_or(u16::MAX);
            let clipped_w = w.min(tabs_area.right().saturating_sub(cur_x));
            if i < tab_rects.len() && clipped_w > 0 && tab_h > 0 {
                tab_rects[i] = Rect::new(cur_x, tabs_area.y, clipped_w, tab_h);
            }
            cur_x = cur_x.saturating_add(w);
            if i == self.active_tab {
                spans.push(Span::styled(
                    title,
                    Style::default()
                        .bg(theme.selection_bg)
                        .fg(theme.selection_fg)
                        .add_modifier(Modifier::BOLD),
                ));
            } else {
                spans.push(Span::styled(title, Style::default().fg(theme.dialog_fg)));
            }
        }
        self.tab_areas.set(tab_rects);

        let tabs_paragraph = Paragraph::new(Line::from(spans)).block(
            Block::default()
                .borders(Borders::BOTTOM)
                .border_style(Style::default().fg(theme.border_inactive)),
        );
        f.render_widget(tabs_paragraph, tabs_area);

        // 2. Render Main Area: 2-column split (left: List, right: Detail Card)
        let main_split = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([
                Constraint::Percentage(40), // Left list
                Constraint::Percentage(60), // Right details
            ])
            .split(main_area);

        let list_area = main_split[0];
        let detail_area = main_split[1];

        // Render List
        let active_names = match self.active_tab {
            0 => &self.project_enums,
            1 => &self.global_enums,
            2 => &self.system_enums,
            _ => unreachable!(),
        };

        let selected_idx = self.list_state.borrow().selected().unwrap_or(0);
        let list_items: Vec<ListItem> = active_names
            .iter()
            .enumerate()
            .map(|(i, name)| {
                let style = if i == selected_idx {
                    Style::default()
                        .bg(theme.selection_bg)
                        .fg(theme.selection_fg)
                } else {
                    Style::default().fg(theme.dialog_fg)
                };
                ListItem::new(format!("  {name} ")).style(style)
            })
            .collect();

        let list = List::new(list_items).block(
            Block::default()
                .borders(Borders::RIGHT)
                .border_style(Style::default().fg(theme.border_inactive)),
        );

        {
            let mut list_state_mut = self.list_state.borrow_mut();
            f.render_stateful_widget(list, list_area, &mut list_state_mut);
        }
        self.list_area.set(Rect::new(
            list_area.x,
            list_area.y,
            list_area.width.saturating_sub(1),
            list_area.height,
        ));

        // Render Detail Card
        let selected_name = self.selected_enum_name();
        if let Some(name) = selected_name {
            let enum_def = match self.active_tab {
                0 => app_state.enums.get(name),
                1 => app_state.user_global_enums.get(name),
                2 => app_state.builtin_enums.get(name),
                _ => None,
            };

            if let Some(def) = enum_def {
                let scope_str = match self.active_tab {
                    0 => "Project-Specific",
                    1 => "Global User TOML",
                    2 => "System Built-In (Read-Only)",
                    _ => "",
                };

                // Usage stats (precomputed in `recalculate_lists`)
                let usage_count = self.usage_counts.get(name).copied().unwrap_or(0);

                let mut detail_lines = vec![
                    Line::from(vec![
                        Span::styled(" Name: ", Style::default().fg(theme.highlight_fg)),
                        Span::styled(
                            &def.name,
                            Style::default()
                                .fg(theme.dialog_fg)
                                .add_modifier(Modifier::BOLD),
                        ),
                    ]),
                    Line::from(vec![
                        Span::styled(" Scope: ", Style::default().fg(theme.highlight_fg)),
                        Span::styled(scope_str, Style::default().fg(theme.dialog_fg)),
                    ]),
                    Line::from(vec![
                        Span::styled(" Usages: ", Style::default().fg(theme.highlight_fg)),
                        Span::styled(
                            format!("{usage_count} instructions"),
                            Style::default().fg(theme.dialog_fg),
                        ),
                    ]),
                ];

                // Description
                detail_lines.push(Line::from(Span::styled(
                    " Description: ",
                    Style::default().fg(theme.highlight_fg),
                )));
                if let Some(desc) = &def.description {
                    for line in desc.lines() {
                        detail_lines.push(Line::from(format!("   {line}")));
                    }
                } else {
                    detail_lines.push(Line::from(Span::styled(
                        "   <None>",
                        Style::default().fg(theme.border_inactive),
                    )));
                }

                detail_lines.push(Line::from(""));
                detail_lines.push(Line::from(Span::styled(
                    " Variants:",
                    Style::default().fg(theme.highlight_fg),
                )));

                for (k, v) in &def.variants {
                    detail_lines.push(Line::from(vec![
                        Span::styled(
                            format!("   ${k:02X} ({k})"),
                            Style::default().fg(theme.block_code_fg),
                        ),
                        Span::styled(" = ", Style::default().fg(theme.border_inactive)),
                        Span::styled(
                            v,
                            Style::default()
                                .fg(theme.block_petscii_text_fg)
                                .add_modifier(Modifier::BOLD),
                        ),
                    ]));
                }

                let details_paragraph = Paragraph::new(detail_lines);
                f.render_widget(details_paragraph, detail_area);
            }
        } else {
            let empty_msg = Paragraph::new(" No enums found in this tier. ")
                .alignment(Alignment::Center)
                .style(Style::default().fg(theme.border_inactive));
            f.render_widget(empty_msg, detail_area);
        }

        // 3. Render Helpers
        let keys_str = match self.active_tab {
            0 | 1 => " [a] Add  [e/Enter] Edit  [d/Del] Delete  [c] Copy to Project  [Esc] Close ",
            2 => " [c] Copy to Project  [Esc] Close (System Enums are Read-Only) ",
            _ => "",
        };
        let helpers = Paragraph::new(keys_str)
            .alignment(Alignment::Center)
            .style(Style::default().fg(theme.highlight_fg));
        f.render_widget(helpers, helpers_area);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use regenerator2000_core::state::{Addr, EnumDefinition, Location};

    #[test]
    fn test_manage_enums_dialog_precomputes_usage_counts() {
        let mut app_state = AppState::new();
        app_state.enums.insert(
            "Colors".to_string(),
            EnumDefinition {
                name: "Colors".to_string(),
                description: None,
                variants: BTreeMap::new(),
                source_file: None,
            },
        );
        app_state
            .annotations
            .update(Location::external_base(Addr(0x1000)), |e| {
                e.enum_usage = Some("Colors".to_string());
            });
        app_state
            .annotations
            .update(Location::external_base(Addr(0x1002)), |e| {
                e.enum_usage = Some("Colors".to_string());
            });

        let dialog = ManageEnumsDialog::new(&app_state);
        assert_eq!(dialog.usage_counts.get("Colors").copied(), Some(2));
    }

    #[test]
    fn test_manage_enums_dialog_mouse_tabs_list_subdialog_and_outside_close() {
        use crate::theme::Theme;
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut app_state = AppState::new();
        app_state.enums.insert(
            "Colors".to_string(),
            EnumDefinition {
                name: "Colors".to_string(),
                description: None,
                variants: BTreeMap::new(),
                source_file: None,
            },
        );
        app_state.enums.insert(
            "Modes".to_string(),
            EnumDefinition {
                name: "Modes".to_string(),
                description: None,
                variants: BTreeMap::new(),
                source_file: None,
            },
        );
        let mut ui_state = UIState::new(Theme::default());
        let mut dialog = ManageEnumsDialog::new(&app_state);

        let mut terminal = Terminal::new(TestBackend::new(100, 30)).expect("create test terminal");
        terminal
            .draw(|f| dialog.render(f, f.area(), &app_state, &mut ui_state))
            .expect("draw ManageEnumsDialog");

        let click = |col: u16, row: u16| MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: col,
            row,
            modifiers: KeyModifiers::NONE,
        };

        // Click Global and System tabs, then back to Project tab.
        let tabs = dialog.tab_areas.get();
        dialog.handle_mouse(click(tabs[1].x, tabs[1].y), &mut app_state, &mut ui_state);
        assert_eq!(dialog.active_tab, 1);
        dialog.handle_mouse(click(tabs[2].x, tabs[2].y), &mut app_state, &mut ui_state);
        assert_eq!(dialog.active_tab, 2);
        dialog.handle_mouse(click(tabs[0].x, tabs[0].y), &mut app_state, &mut ui_state);
        assert_eq!(dialog.active_tab, 0);

        // Scroll down selects the second project enum ("Modes"), scroll up returns to 0.
        dialog.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::ScrollDown,
                column: 0,
                row: 0,
                modifiers: KeyModifiers::NONE,
            },
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.list_state.borrow().selected(), Some(1));
        dialog.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::ScrollUp,
                column: 0,
                row: 0,
                modifiers: KeyModifiers::NONE,
            },
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.list_state.borrow().selected(), Some(0));

        // Double-click row 1 opens EditEnumDialog sub-dialog.
        let list_area = dialog.list_area.get();
        dialog.handle_mouse(
            click(list_area.x, list_area.y + 1),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.list_state.borrow().selected(), Some(1));
        assert!(dialog.sub_dialog.is_none());
        dialog.handle_mouse(
            click(list_area.x, list_area.y + 1),
            &mut app_state,
            &mut ui_state,
        );
        assert!(dialog.sub_dialog.is_some());

        // Render sub-dialog, then test handle_close_click ([x]) dismisses only sub-dialog.
        terminal
            .draw(|f| dialog.render(f, f.area(), &app_state, &mut ui_state))
            .expect("draw ManageEnumsDialog with EditEnumDialog sub-dialog");
        assert_eq!(dialog.handle_close_click(), WidgetResult::Handled);
        assert!(dialog.sub_dialog.is_none());
        assert_eq!(dialog.handle_close_click(), WidgetResult::Close);

        // Clicking outside ManageEnumsDialog closes it.
        assert_eq!(
            dialog.handle_mouse(click(0, 0), &mut app_state, &mut ui_state),
            WidgetResult::Close
        );
    }

    #[test]
    fn test_manage_enums_dialog_mouse_scrolled_list_double_click() {
        use crate::theme::Theme;
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut app_state = AppState::new();
        for idx in 0..20 {
            let name = format!("Enum_{idx:02}");
            app_state.enums.insert(
                name.clone(),
                EnumDefinition {
                    name,
                    description: None,
                    variants: BTreeMap::new(),
                    source_file: None,
                },
            );
        }
        let mut ui_state = UIState::new(Theme::default());
        let mut dialog = ManageEnumsDialog::new(&app_state);
        // Select the last item so Ratatui scrolls the list down.
        dialog.list_state.borrow_mut().select(Some(19));

        let mut terminal = Terminal::new(TestBackend::new(100, 20)).expect("create test terminal");
        terminal
            .draw(|f| dialog.render(f, f.area(), &app_state, &mut ui_state))
            .expect("draw scrolled ManageEnumsDialog");

        let offset = dialog.list_state.borrow().offset();
        assert!(offset > 0, "list must be scrolled past offset 0");

        let click = |col: u16, row: u16| MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: col,
            row,
            modifiers: KeyModifiers::NONE,
        };
        let list_area = dialog.list_area.get();
        // First click on top visible row selects `offset` (NOT item 0); re-render keeps `offset`.
        dialog.handle_mouse(
            click(list_area.x, list_area.y),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.list_state.borrow().selected(), Some(offset));
        terminal
            .draw(|f| dialog.render(f, f.area(), &app_state, &mut ui_state))
            .expect("re-draw scrolled ManageEnumsDialog after first click");
        assert_eq!(dialog.list_state.borrow().offset(), offset);

        // Second click on the same row opens EditEnumDialog for item `offset`.
        dialog.handle_mouse(
            click(list_area.x, list_area.y),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.list_state.borrow().selected(), Some(offset));
        assert!(dialog.sub_dialog.is_some());
    }
}
