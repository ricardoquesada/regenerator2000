//! Modal dialog for creating or editing a project or global enum definition.

use crate::ui::widget::{self, ClickTracker, Widget, WidgetResult};
use crate::ui_state::{AppAction, UIState};
use crate::utils;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph};
use ratatui_textarea::TextArea;
use regenerator2000_core::state::{AppState, EnumDefinition};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::num::ParseIntError;

/// Target storage scope for an enum created or edited in [`EditEnumDialog`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnumScope {
    /// Stored in the active `.regen2000proj` project file.
    Project,
    /// Stored in the global user enum configuration.
    Global,
}

/// Modal dialog for creating or editing a project or global [`EnumDefinition`].
pub struct EditEnumDialog {
    original_def: Option<EnumDefinition>,
    scope: EnumScope,
    name_textarea: TextArea<'static>,
    desc_textarea: TextArea<'static>,
    variants: Vec<(String, String)>, // (Key string, Value string)
    list_state: RefCell<ListState>,
    active_focus: usize, // 0 = Name, 1 = Description, 2 = Variants List
    sub_dialog: Option<AddVariantDialog>,
    dialog_area: Cell<Rect>,
    name_area: Cell<Rect>,
    desc_area: Cell<Rect>,
    vars_area: Cell<Rect>,
    list_area: Cell<Rect>,
    last_click: ClickTracker<usize>,
}

impl EditEnumDialog {
    /// Creates an [`EditEnumDialog`] optionally pre-populated with `original_def`.
    #[must_use]
    pub fn new(original_def: Option<EnumDefinition>, scope: EnumScope) -> Self {
        let mut name_textarea = TextArea::default();
        let mut desc_textarea = TextArea::default();
        let mut variants = Vec::new();

        name_textarea.set_cursor_line_style(Style::default());
        desc_textarea.set_cursor_line_style(Style::default());

        if let Some(def) = &original_def {
            name_textarea.insert_str(&def.name);
            if let Some(d) = &def.description {
                desc_textarea.insert_str(d);
            }
            for (k, v) in &def.variants {
                variants.push((format!("0x{k:02X}"), v.clone()));
            }
        }

        let mut list_state = ListState::default();
        if !variants.is_empty() {
            list_state.select(Some(0));
        }

        Self {
            original_def,
            scope,
            name_textarea,
            desc_textarea,
            variants,
            list_state: RefCell::new(list_state),
            active_focus: 0,
            sub_dialog: None,
            dialog_area: Cell::new(Rect::default()),
            name_area: Cell::new(Rect::default()),
            desc_area: Cell::new(Rect::default()),
            vars_area: Cell::new(Rect::default()),
            list_area: Cell::new(Rect::default()),
            last_click: ClickTracker::new(),
        }
    }

    fn move_variant_up(&mut self) {
        if !self.variants.is_empty() {
            let mut list_state = self.list_state.borrow_mut();
            let selected = list_state.selected().unwrap_or(0);
            if selected > 0 {
                list_state.select(Some(selected - 1));
            }
        }
    }

    fn move_variant_down(&mut self) {
        let len = self.variants.len();
        if len > 0 {
            let mut list_state = self.list_state.borrow_mut();
            let selected = list_state.selected().unwrap_or(0);
            if selected + 1 < len {
                list_state.select(Some(selected + 1));
            }
        }
    }

    fn open_selected_variant(&mut self) {
        if let Some(sel) = self.list_state.borrow().selected()
            && sel < self.variants.len()
        {
            let (k, v) = &self.variants[sel];
            self.sub_dialog = Some(AddVariantDialog::new(Some(k), Some(v)));
        }
    }

    fn name(&self) -> String {
        self.name_textarea.lines().join("").trim().to_string()
    }

    fn description(&self) -> Option<String> {
        let desc = self.desc_textarea.lines().join("\n").trim().to_string();
        if desc.is_empty() { None } else { Some(desc) }
    }
}

impl Widget for EditEnumDialog {
    fn render(&self, f: &mut Frame, area: Rect, app_state: &AppState, ui_state: &mut UIState) {
        if let Some(sub) = &self.sub_dialog {
            self.render_background(f, area, app_state, ui_state);
            sub.render(f, area, ui_state);
            return;
        }
        self.render_background(f, area, app_state, ui_state);
    }

    fn handle_input(
        &mut self,
        key: KeyEvent,
        app_state: &mut AppState,
        ui_state: &mut UIState,
    ) -> WidgetResult {
        // Delegate inputs to sub-dialog if active
        if let Some(sub) = &mut self.sub_dialog {
            match sub.handle_input(key, ui_state) {
                AddVariantResult::Close => {
                    self.sub_dialog = None;
                    return WidgetResult::Handled;
                }
                AddVariantResult::Submit(key_num, value) => {
                    let key_str = format!("0x{key_num:02X}");
                    let is_edit = sub.is_edit;
                    self.sub_dialog = None;
                    let mut list_state = self.list_state.borrow_mut();
                    if is_edit
                        && let Some(sel) = list_state.selected()
                        && sel < self.variants.len()
                    {
                        self.variants[sel] = (key_str, value);
                        if let Some(dup_idx) =
                            self.variants.iter().enumerate().position(|(i, (k, _))| {
                                i != sel && parse_variant_key(k) == Ok(key_num)
                            })
                        {
                            self.variants.remove(dup_idx);
                            let new_sel = if dup_idx < sel { sel - 1 } else { sel };
                            list_state.select(Some(new_sel));
                        }
                    } else if let Some(existing_idx) = self
                        .variants
                        .iter()
                        .position(|(k, _)| parse_variant_key(k) == Ok(key_num))
                    {
                        self.variants[existing_idx] = (key_str, value);
                        list_state.select(Some(existing_idx));
                    } else {
                        self.variants.push((key_str, value));
                        list_state.select(Some(self.variants.len() - 1));
                    }
                    return WidgetResult::Handled;
                }
                AddVariantResult::Handled => return WidgetResult::Handled,
            }
        }

        match key.code {
            KeyCode::Esc => WidgetResult::Close,
            KeyCode::Tab => {
                self.active_focus = (self.active_focus + 1) % 3;
                WidgetResult::Handled
            }
            KeyCode::BackTab => {
                self.active_focus = if self.active_focus == 0 {
                    2
                } else {
                    self.active_focus - 1
                };
                WidgetResult::Handled
            }
            KeyCode::Up | KeyCode::Char('k')
                if self.active_focus == 2 && key.modifiers == KeyModifiers::empty() =>
            {
                self.move_variant_up();
                WidgetResult::Handled
            }
            KeyCode::Down | KeyCode::Char('j')
                if self.active_focus == 2 && key.modifiers == KeyModifiers::empty() =>
            {
                self.move_variant_down();
                WidgetResult::Handled
            }
            // Add Variant row
            KeyCode::Char('a') if self.active_focus == 2 && key.modifiers.is_empty() => {
                self.sub_dialog = Some(AddVariantDialog::new(None, None));
                WidgetResult::Handled
            }
            // Edit Variant row
            KeyCode::Char('e') if self.active_focus == 2 && key.modifiers.is_empty() => {
                self.open_selected_variant();
                WidgetResult::Handled
            }
            KeyCode::Enter if self.active_focus == 2 => {
                self.open_selected_variant();
                WidgetResult::Handled
            }
            // Delete Variant row
            KeyCode::Char('d') if self.active_focus == 2 && key.modifiers.is_empty() => {
                let mut list_state = self.list_state.borrow_mut();
                if let Some(sel) = list_state.selected()
                    && sel < self.variants.len()
                {
                    self.variants.remove(sel);
                    let len = self.variants.len();
                    if len > 0 {
                        list_state.select(Some(sel.min(len - 1)));
                    } else {
                        list_state.select(None);
                    }
                }
                WidgetResult::Handled
            }
            KeyCode::Delete if self.active_focus == 2 => {
                let mut list_state = self.list_state.borrow_mut();
                if let Some(sel) = list_state.selected()
                    && sel < self.variants.len()
                {
                    self.variants.remove(sel);
                    let len = self.variants.len();
                    if len > 0 {
                        list_state.select(Some(sel.min(len - 1)));
                    } else {
                        list_state.select(None);
                    }
                }
                WidgetResult::Handled
            }
            // Save everything
            KeyCode::Char('s') if key.modifiers == KeyModifiers::CONTROL => {
                self.save_enum(app_state, ui_state)
            }
            _ => {
                // Forward text inputs (strictly single-line)
                if self.active_focus == 0 {
                    widget::single_line_textarea_input(&mut self.name_textarea, key);
                } else if self.active_focus == 1 {
                    widget::single_line_textarea_input(&mut self.desc_textarea, key);
                }
                WidgetResult::Handled
            }
        }
    }

    fn handle_mouse(
        &mut self,
        mouse: MouseEvent,
        _app_state: &mut AppState,
        _ui_state: &mut UIState,
    ) -> WidgetResult {
        if let Some(sub) = &mut self.sub_dialog {
            if matches!(sub.handle_mouse(mouse), AddVariantResult::Close) {
                self.sub_dialog = None;
            }
            return WidgetResult::Handled;
        }

        let dialog_area = self.dialog_area.get();
        if dialog_area.width == 0 || dialog_area.height == 0 {
            return WidgetResult::Handled;
        }

        match mouse.kind {
            MouseEventKind::ScrollUp
                if self.active_focus == 2
                    || widget::rect_contains(self.vars_area.get(), mouse.column, mouse.row) =>
            {
                self.active_focus = 2;
                self.last_click.clear();
                self.move_variant_up();
                WidgetResult::Handled
            }
            MouseEventKind::ScrollDown
                if self.active_focus == 2
                    || widget::rect_contains(self.vars_area.get(), mouse.column, mouse.row) =>
            {
                self.active_focus = 2;
                self.last_click.clear();
                self.move_variant_down();
                WidgetResult::Handled
            }
            MouseEventKind::Down(MouseButton::Left) => {
                if !widget::rect_contains(dialog_area, mouse.column, mouse.row) {
                    self.last_click.clear();
                    return WidgetResult::Close;
                }
                let name_area = self.name_area.get();
                let desc_area = self.desc_area.get();
                let vars_area = self.vars_area.get();
                if widget::rect_contains(name_area, mouse.column, mouse.row) {
                    self.last_click.clear();
                    self.active_focus = 0;
                    widget::jump_textarea_cursor(&mut self.name_textarea, name_area, mouse, true);
                } else if widget::rect_contains(desc_area, mouse.column, mouse.row) {
                    self.last_click.clear();
                    self.active_focus = 1;
                    widget::jump_textarea_cursor(&mut self.desc_textarea, desc_area, mouse, false);
                } else if widget::rect_contains(vars_area, mouse.column, mouse.row) {
                    self.active_focus = 2;
                    let list_area = self.list_area.get();
                    if widget::rect_contains(list_area, mouse.column, mouse.row) {
                        let clicked_idx = self
                            .list_state
                            .borrow()
                            .offset()
                            .saturating_add(usize::from(mouse.row.saturating_sub(list_area.y)));
                        if clicked_idx < self.variants.len() {
                            self.list_state.borrow_mut().select(Some(clicked_idx));
                            if self.last_click.register(clicked_idx) {
                                self.open_selected_variant();
                            }
                        }
                    }
                }
                WidgetResult::Handled
            }
            _ => WidgetResult::Handled,
        }
    }

    fn handle_close_click(&mut self) -> WidgetResult {
        if self.sub_dialog.is_some() {
            self.sub_dialog = None;
            WidgetResult::Handled
        } else {
            WidgetResult::Close
        }
    }
}

fn parse_variant_key(k_str: &str) -> Result<u16, ParseIntError> {
    let k_trimmed = k_str.trim();
    if let Some(hex) = k_trimmed
        .strip_prefix("0x")
        .or_else(|| k_trimmed.strip_prefix("0X"))
    {
        u16::from_str_radix(hex, 16)
    } else if let Some(hex) = k_trimmed.strip_prefix('$') {
        u16::from_str_radix(hex, 16)
    } else {
        k_trimmed.parse::<u16>()
    }
}

impl EditEnumDialog {
    fn save_enum(&self, app_state: &AppState, ui_state: &mut UIState) -> WidgetResult {
        let name = self.name();
        let is_rename = self.original_def.as_ref().is_none_or(|d| d.name != name);
        if is_rename && let Err(err) = app_state.validate_new_enum_name(&name) {
            ui_state.set_status_message(format!("Error: {err}"));
            return WidgetResult::Handled;
        }

        let mut variants_map = BTreeMap::new();
        for (k_str, v_str) in &self.variants {
            if let Ok(val) = parse_variant_key(k_str) {
                variants_map.insert(val, v_str.clone());
            } else {
                ui_state.set_status_message(format!("Error: Invalid variant key '{k_str}'"));
                return WidgetResult::Handled;
            }
        }

        let is_rename = self.original_def.as_ref().is_some_and(|d| d.name != name);
        let new_def = EnumDefinition {
            name: name.clone(),
            description: self.description(),
            variants: variants_map,
            source_file: if is_rename {
                None
            } else {
                self.original_def
                    .as_ref()
                    .and_then(|d| d.source_file.clone())
            },
        };

        let rename_from = self.original_def.as_ref().map(|d| d.name.clone());
        match self.scope {
            EnumScope::Global => WidgetResult::Action(AppAction::ApplyGlobalEnumDefinition {
                name,
                definition: Some(new_def),
                rename_from,
            }),
            EnumScope::Project => WidgetResult::Action(AppAction::ApplyEnumDefinition {
                name,
                definition: Some(new_def),
                rename_from,
            }),
        }
    }

    fn render_background(
        &self,
        f: &mut Frame,
        area: Rect,
        _app_state: &AppState,
        ui_state: &mut UIState,
    ) {
        let theme = &ui_state.theme;
        let mode_str = if self.original_def.is_some() {
            "Edit"
        } else {
            "Add"
        };
        let scope_str = match self.scope {
            EnumScope::Global => "Global",
            EnumScope::Project => "Project",
        };
        let title = format!(" {mode_str} {scope_str} Enum ");
        let block = widget::create_dialog_block(&title, theme);

        let area = utils::centered_rect_adaptive(60, 65, 0, 22, area);
        self.dialog_area.set(area);
        ui_state.active_dialog_area = area;

        f.render_widget(Clear, area);
        f.render_widget(block.clone(), area);

        let inner = block.inner(area);

        // Layout: name input (3 lines), description input (5 lines), variants list (remaining)
        let layout = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(3), // Name input
                Constraint::Length(5), // Description input
                Constraint::Min(0),    // Variants list table
                Constraint::Length(1), // Helpers
            ])
            .split(inner);

        let name_area = layout[0];
        let desc_area = layout[1];
        let vars_area = layout[2];
        let helpers_area = layout[3];
        self.name_area.set(name_area);
        self.desc_area.set(desc_area);
        self.vars_area.set(vars_area);

        // Render Name Input
        let mut name_ta = self.name_textarea.clone();
        let name_border_fg = if self.active_focus == 0 {
            theme.highlight_fg
        } else {
            theme.border_inactive
        };
        name_ta.set_block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(name_border_fg))
                .title(" Enum Name "),
        );
        name_ta.set_style(Style::default().fg(theme.dialog_fg));
        f.render_widget(&name_ta, name_area);

        // Render Description Input
        let mut desc_ta = self.desc_textarea.clone();
        let desc_border_fg = if self.active_focus == 1 {
            theme.highlight_fg
        } else {
            theme.border_inactive
        };
        desc_ta.set_block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(desc_border_fg))
                .title(" Description "),
        );
        desc_ta.set_style(Style::default().fg(theme.dialog_fg));
        f.render_widget(&desc_ta, desc_area);

        // Render Variants list
        let vars_border_fg = if self.active_focus == 2 {
            theme.highlight_fg
        } else {
            theme.border_inactive
        };
        let list_block = Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(vars_border_fg))
            .title(" Variants ($XX = NAME) ");

        let list_inner = list_block.inner(vars_area);
        self.list_area.set(list_inner);
        f.render_widget(list_block, vars_area);

        let selected_idx = self.list_state.borrow().selected().unwrap_or(0);
        let list_items: Vec<ListItem> = self
            .variants
            .iter()
            .enumerate()
            .map(|(i, (k, v))| {
                let style = if i == selected_idx && self.active_focus == 2 {
                    Style::default()
                        .bg(theme.selection_bg)
                        .fg(theme.selection_fg)
                } else {
                    Style::default().fg(theme.dialog_fg)
                };
                ListItem::new(Line::from(vec![
                    Span::styled(format!("  {k} "), Style::default().fg(theme.block_code_fg)),
                    Span::styled(" = ", Style::default().fg(theme.border_inactive)),
                    Span::styled(v, Style::default().add_modifier(Modifier::BOLD)),
                ]))
                .style(style)
            })
            .collect();

        let list = List::new(list_items);
        let mut list_state_mut = self.list_state.borrow_mut();
        f.render_stateful_widget(list, list_inner, &mut list_state_mut);

        // Render Helpers
        let helpers_str = match self.active_focus {
            0 | 1 => " [Tab] Focus Next  [Ctrl+S] Save  [Esc] Cancel ",
            2 => {
                " [a] Add Var  [e/Enter] Edit Var  [d/Del] Delete Var  [Tab] Focus Next  [Ctrl+S] Save "
            }
            _ => "",
        };
        let helpers = Paragraph::new(helpers_str)
            .alignment(Alignment::Center)
            .style(Style::default().fg(theme.highlight_fg));
        f.render_widget(helpers, helpers_area);
    }
}

// =============================================================================
// Nested Add/Edit Variant row Dialog
// =============================================================================
enum AddVariantResult {
    Handled,
    Close,
    Submit(u16, String),
}

struct AddVariantDialog {
    is_edit: bool,
    key_ta: TextArea<'static>,
    val_ta: TextArea<'static>,
    active_focus: usize, // 0 = Key, 1 = Value
    dialog_area: Cell<Rect>,
    key_area: Cell<Rect>,
    val_area: Cell<Rect>,
}

impl AddVariantDialog {
    fn new(initial_key: Option<&str>, initial_val: Option<&str>) -> Self {
        let mut key_ta = TextArea::default();
        let mut val_ta = TextArea::default();
        key_ta.set_cursor_line_style(Style::default());
        val_ta.set_cursor_line_style(Style::default());

        let is_edit = initial_key.is_some();
        if let Some(k) = initial_key {
            key_ta.insert_str(k);
        }
        if let Some(v) = initial_val {
            val_ta.insert_str(v);
        }

        Self {
            is_edit,
            key_ta,
            val_ta,
            active_focus: usize::from(is_edit),
            dialog_area: Cell::new(Rect::default()),
            key_area: Cell::new(Rect::default()),
            val_area: Cell::new(Rect::default()),
        }
    }

    fn render(&self, f: &mut Frame, area: Rect, ui_state: &mut UIState) {
        let theme = &ui_state.theme;
        let title = if self.is_edit {
            " Edit Variant "
        } else {
            " Add Variant "
        };
        let block = widget::create_dialog_block(title, theme);

        let area = utils::centered_rect_adaptive(45, 30, 0, 10, area);
        self.dialog_area.set(area);
        ui_state.active_dialog_area = area;

        f.render_widget(Clear, area);
        f.render_widget(block.clone(), area);

        let inner = block.inner(area);

        let layout = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(3), // Key input
                Constraint::Length(3), // Value input
                Constraint::Length(1), // Helper
            ])
            .split(inner);
        self.key_area.set(layout[0]);
        self.val_area.set(layout[1]);

        let mut key_textarea = self.key_ta.clone();
        let key_border_fg = if self.active_focus == 0 {
            theme.highlight_fg
        } else {
            theme.border_inactive
        };
        key_textarea.set_block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(key_border_fg))
                .title(" Key (e.g., 0x01, $0A, 15) "),
        );
        key_textarea.set_style(Style::default().fg(theme.dialog_fg));
        f.render_widget(&key_textarea, layout[0]);

        let mut val_textarea = self.val_ta.clone();
        let val_border_fg = if self.active_focus == 1 {
            theme.highlight_fg
        } else {
            theme.border_inactive
        };
        val_textarea.set_block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(val_border_fg))
                .title(" Variant Name "),
        );
        val_textarea.set_style(Style::default().fg(theme.dialog_fg));
        f.render_widget(&val_textarea, layout[1]);

        let helpers = Paragraph::new(" [Tab] Next  [Enter] Apply  [Esc] Cancel ")
            .alignment(Alignment::Center)
            .style(Style::default().fg(theme.highlight_fg));
        f.render_widget(helpers, layout[2]);
    }

    fn handle_input(&mut self, key: KeyEvent, ui_state: &mut UIState) -> AddVariantResult {
        match key.code {
            KeyCode::Esc => AddVariantResult::Close,
            KeyCode::Tab => {
                self.active_focus = (self.active_focus + 1) % 2;
                AddVariantResult::Handled
            }
            KeyCode::BackTab => {
                self.active_focus = usize::from(self.active_focus == 0);
                AddVariantResult::Handled
            }
            KeyCode::Enter => {
                let key_str = self.key_ta.lines().join("").trim().to_string();
                let val_str = self.val_ta.lines().join("").trim().to_string();

                if key_str.is_empty() || val_str.is_empty() {
                    ui_state.set_status_message("Error: Both fields must be filled.");
                    return AddVariantResult::Handled;
                }

                if let Ok(val) = parse_variant_key(&key_str) {
                    AddVariantResult::Submit(val, val_str)
                } else {
                    ui_state
                        .set_status_message("Error: Key must be a valid number (dec or hex 0x/$).");
                    AddVariantResult::Handled
                }
            }
            _ => {
                if self.active_focus == 0 {
                    widget::single_line_textarea_input(&mut self.key_ta, key);
                } else {
                    widget::single_line_textarea_input(&mut self.val_ta, key);
                }
                AddVariantResult::Handled
            }
        }
    }

    fn handle_mouse(&mut self, mouse: MouseEvent) -> AddVariantResult {
        let dialog_area = self.dialog_area.get();
        if dialog_area.width == 0
            || dialog_area.height == 0
            || !matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left))
        {
            return AddVariantResult::Handled;
        }
        if !widget::rect_contains(dialog_area, mouse.column, mouse.row) {
            return AddVariantResult::Close;
        }
        let key_area = self.key_area.get();
        let val_area = self.val_area.get();
        if widget::rect_contains(key_area, mouse.column, mouse.row) {
            self.active_focus = 0;
            widget::jump_textarea_cursor(&mut self.key_ta, key_area, mouse, true);
        } else if widget::rect_contains(val_area, mouse.column, mouse.row) {
            self.active_focus = 1;
            widget::jump_textarea_cursor(&mut self.val_ta, val_area, mouse, true);
        }
        AddVariantResult::Handled
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Theme;

    #[test]
    fn test_edit_enum_replaces_existing_variant_with_duplicate_key() {
        let mut app_state = AppState::new();
        let mut ui_state = UIState::new(Theme::default());
        let mut def = EnumDefinition {
            name: "Colors".to_string(),
            description: None,
            variants: BTreeMap::new(),
            source_file: None,
        };
        def.variants.insert(1, "BLACK".to_string());

        let mut dialog = EditEnumDialog::new(Some(def), EnumScope::Project);
        dialog.active_focus = 2;

        // Open AddVariantDialog via 'a'
        dialog.handle_input(
            KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        if let Some(sub) = &mut dialog.sub_dialog {
            sub.key_ta.insert_str("$01");
            sub.val_ta.insert_str("WHITE");
        }

        dialog.handle_input(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );

        assert_eq!(dialog.variants.len(), 1);
        assert_eq!(
            dialog.variants[0],
            ("0x01".to_string(), "WHITE".to_string())
        );
    }

    #[test]
    fn test_renaming_global_enum_clears_source_file() {
        let mut app_state = AppState::new();
        let mut ui_state = UIState::new(Theme::default());
        let mut def = EnumDefinition {
            name: "OldGlobal".to_string(),
            description: None,
            variants: BTreeMap::new(),
            source_file: Some("old_global.yaml".to_string()),
        };
        def.variants.insert(1, "ONE".to_string());

        let mut dialog = EditEnumDialog::new(Some(def), EnumScope::Global);
        dialog.active_focus = 0;
        // Replace name with "NewGlobal"
        dialog.name_textarea.select_all();
        dialog.name_textarea.cut();
        dialog.name_textarea.insert_str("NewGlobal");
        // Save via Ctrl+S
        let result = dialog.handle_input(
            KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL),
            &mut app_state,
            &mut ui_state,
        );
        match result {
            WidgetResult::Action(AppAction::ApplyGlobalEnumDefinition {
                name,
                definition: Some(new_def),
                rename_from,
            }) => {
                assert_eq!(name, "NewGlobal");
                assert_eq!(rename_from.as_deref(), Some("OldGlobal"));
                assert_eq!(
                    new_def.source_file, None,
                    "renaming a global enum must clear source_file"
                );
            }
            other => panic!("expected ApplyGlobalEnumDefinition, got {other:?}"),
        }
    }

    #[test]
    fn test_edit_enum_and_add_variant_mouse_interactions() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut app_state = AppState::new();
        let mut ui_state = UIState::new(Theme::default());
        let mut def = EnumDefinition {
            name: "Colors".to_string(),
            description: Some("Palette".to_string()),
            variants: BTreeMap::new(),
            source_file: None,
        };
        def.variants.insert(0, "BLACK".to_string());
        def.variants.insert(1, "WHITE".to_string());

        let mut dialog = EditEnumDialog::new(Some(def), EnumScope::Project);
        let mut terminal = Terminal::new(TestBackend::new(100, 30)).expect("create test terminal");
        terminal
            .draw(|f| dialog.render(f, f.area(), &app_state, &mut ui_state))
            .expect("draw EditEnumDialog");

        let click = |col: u16, row: u16| MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: col,
            row,
            modifiers: KeyModifiers::NONE,
        };

        // Click Description and Name fields to switch focus.
        let desc_area = dialog.desc_area.get();
        dialog.handle_mouse(
            click(desc_area.x + 2, desc_area.y + 1),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.active_focus, 1);

        let name_area = dialog.name_area.get();
        dialog.handle_mouse(
            click(name_area.x + 2, name_area.y + 1),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.active_focus, 0);

        // Click Variants list focuses it, scroll down selects index 1, double-click opens AddVariantDialog.
        let list_area = dialog.list_area.get();
        dialog.handle_mouse(
            click(list_area.x, list_area.y),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.active_focus, 2);
        assert_eq!(dialog.list_state.borrow().selected(), Some(0));

        dialog.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::ScrollDown,
                column: list_area.x,
                row: list_area.y,
                modifiers: KeyModifiers::NONE,
            },
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.list_state.borrow().selected(), Some(1));

        dialog.handle_mouse(
            click(list_area.x, list_area.y + 1),
            &mut app_state,
            &mut ui_state,
        );
        dialog.handle_mouse(
            click(list_area.x, list_area.y + 1),
            &mut app_state,
            &mut ui_state,
        );
        assert!(dialog.sub_dialog.is_some());

        // Render AddVariantDialog, click Key and Value boxes, then test handle_close_click ([x]).
        terminal
            .draw(|f| dialog.render(f, f.area(), &app_state, &mut ui_state))
            .expect("draw AddVariantDialog");
        let (key_rect, val_rect) = {
            let sub = dialog.sub_dialog.as_ref().expect("sub_dialog open");
            (sub.key_area.get(), sub.val_area.get())
        };
        dialog.handle_mouse(
            click(key_rect.x + 1, key_rect.y + 1),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(
            dialog
                .sub_dialog
                .as_ref()
                .expect("sub_dialog open")
                .active_focus,
            0
        );
        dialog.handle_mouse(
            click(val_rect.x + 1, val_rect.y + 1),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(
            dialog
                .sub_dialog
                .as_ref()
                .expect("sub_dialog open")
                .active_focus,
            1
        );

        assert_eq!(dialog.handle_close_click(), WidgetResult::Handled);
        assert!(dialog.sub_dialog.is_none());
        assert_eq!(dialog.handle_close_click(), WidgetResult::Close);

        // Clicking outside EditEnumDialog closes it.
        assert_eq!(
            dialog.handle_mouse(click(0, 0), &mut app_state, &mut ui_state),
            WidgetResult::Close
        );
    }

    #[test]
    fn test_edit_enum_scrolled_variants_scroll_focus_and_double_click() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut app_state = AppState::new();
        let mut ui_state = UIState::new(Theme::default());
        let mut def = EnumDefinition {
            name: "BigEnum".to_string(),
            description: None,
            variants: BTreeMap::new(),
            source_file: None,
        };
        for i in 0..20u16 {
            def.variants.insert(i, format!("VAL_{i:02}"));
        }

        let mut dialog = EditEnumDialog::new(Some(def), EnumScope::Project);
        dialog.list_state.borrow_mut().select(Some(19));

        let mut terminal = Terminal::new(TestBackend::new(100, 22)).expect("create test terminal");
        terminal
            .draw(|f| dialog.render(f, f.area(), &app_state, &mut ui_state))
            .expect("draw scrolled EditEnumDialog");

        let vars_area = dialog.vars_area.get();
        let list_area = dialog.list_area.get();
        let offset = dialog.list_state.borrow().offset();
        assert!(offset > 0, "variants list must be scrolled past offset 0");

        // Scrolling over vars_area while active_focus == 0 focuses the variants list.
        dialog.active_focus = 0;
        dialog.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::ScrollUp,
                column: vars_area.x + 1,
                row: vars_area.y + 1,
                modifiers: KeyModifiers::NONE,
            },
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.active_focus, 2);

        let click = |col: u16, row: u16| MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: col,
            row,
            modifiers: KeyModifiers::NONE,
        };
        terminal
            .draw(|f| dialog.render(f, f.area(), &app_state, &mut ui_state))
            .expect("re-draw scrolled EditEnumDialog");
        let offset = dialog.list_state.borrow().offset();
        dialog.handle_mouse(
            click(list_area.x, list_area.y),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.list_state.borrow().selected(), Some(offset));
        terminal
            .draw(|f| dialog.render(f, f.area(), &app_state, &mut ui_state))
            .expect("re-draw after first click");
        assert_eq!(dialog.list_state.borrow().offset(), offset);

        dialog.handle_mouse(
            click(list_area.x, list_area.y),
            &mut app_state,
            &mut ui_state,
        );
        let sub = dialog.sub_dialog.as_ref().expect("AddVariantDialog opened");
        assert_eq!(sub.val_ta.lines().join(""), format!("VAL_{offset:02}"));
    }

    #[test]
    fn edit_enum_dialog_ignores_ctrl_d_on_variants_and_ctrl_j_m_o_in_single_line_inputs() {
        let mut app_state = AppState::new();
        let mut ui_state = UIState::new(Theme::default());
        let mut variants = BTreeMap::new();
        variants.insert(0, "ZERO".to_string());
        let def = EnumDefinition {
            name: "TEST".to_string(),
            description: Some("desc".to_string()),
            variants,
            source_file: None,
        };
        let mut dialog = EditEnumDialog::new(Some(def), EnumScope::Project);

        // Ctrl+D on Variants focus must not delete the selected variant.
        dialog.active_focus = 2;
        dialog.handle_input(
            KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(
            dialog.variants.len(),
            1,
            "Ctrl+D must not delete selected variant"
        );

        // Ctrl+J / Ctrl+M / Ctrl+O in name_textarea must not split lines.
        dialog.active_focus = 0;
        for ch in ['j', 'm', 'o'] {
            dialog.handle_input(
                KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL),
                &mut app_state,
                &mut ui_state,
            );
        }
        assert_eq!(
            dialog.name_textarea.lines().len(),
            1,
            "single-line name_textarea must remain 1 line after Ctrl+J/M/O"
        );
    }
}
