//! Modal dialog (`e`) for applying or clearing an enum on an instruction operand or data item.

use crate::ui::dialog_edit_enum::{EditEnumDialog, EnumScope};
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
use regenerator2000_core::state::{Addr, AppState, EnumDefinition, Location};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq)]
enum EnumListItem {
    NoneOption,
    Separator,
    EnumEntry {
        name: String,
        matching_variant: Option<String>,
        is_matching: bool,
    },
}

/// Modal dialog for selecting or creating an enum to apply at a [`Location`].
pub struct ApplyEnumDialog {
    search_textarea: TextArea<'static>,
    address: Addr,
    location: Location,
    value: u16,
    list_state: RefCell<ListState>,
    filtered_items: Vec<EnumListItem>,
    sub_dialog: Option<Box<dyn Widget>>,
    dialog_area: Cell<Rect>,
    list_area: Cell<Rect>,
    last_click: ClickTracker<usize>,
}

impl ApplyEnumDialog {
    /// Creates a new [`ApplyEnumDialog`] focused on the matching enums for `value`.
    #[must_use]
    pub fn new(address: Addr, location: Location, value: u16, app_state: &AppState) -> Self {
        let mut list_state = ListState::default();
        list_state.select(Some(0)); // Start focused on <None> or first item

        let mut search_textarea = TextArea::default();
        search_textarea.set_block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default()),
        );
        search_textarea.set_cursor_line_style(Style::default());
        search_textarea.set_cursor_style(Style::default().add_modifier(Modifier::REVERSED));

        let mut dialog = Self {
            search_textarea,
            address,
            location,
            value,
            list_state: RefCell::new(list_state),
            filtered_items: Vec::new(),
            sub_dialog: None,
            dialog_area: Cell::new(Rect::default()),
            list_area: Cell::new(Rect::default()),
            last_click: ClickTracker::new(),
        };
        dialog.recalculate_filtered_items(app_state);
        let default_idx = dialog.default_selected_index();
        dialog.list_state.borrow_mut().select(default_idx);
        dialog
    }

    /// Returns the preferred default selection index for the current `filtered_items` list.
    ///
    /// Prioritizes the first enum that defines a variant for `self.value` (`is_matching == true`).
    /// When the user has typed a non-empty search query and no matching-variant enum exists,
    /// selects the first filtered `EnumEntry` so pressing `Enter` applies the filtered result
    /// rather than clearing the enum via `<None>`. Falls back to index `0` (`<None>`) otherwise.
    #[must_use]
    fn default_selected_index(&self) -> Option<usize> {
        if self.filtered_items.is_empty() {
            return None;
        }
        if let Some(idx) = self.filtered_items.iter().position(|item| {
            matches!(
                item,
                EnumListItem::EnumEntry {
                    is_matching: true,
                    ..
                }
            )
        }) {
            return Some(idx);
        }
        let has_query = !self.search_textarea.lines().join("").trim().is_empty();
        if has_query
            && let Some(idx) = self
                .filtered_items
                .iter()
                .position(|item| matches!(item, EnumListItem::EnumEntry { .. }))
        {
            return Some(idx);
        }
        Some(0)
    }

    fn recalculate_filtered_items(&mut self, app_state: &AppState) {
        let search_query = self.search_textarea.lines().join("").trim().to_lowercase();

        // Combine enums using 3-tier precedence (local > global > builtin) without cloning keys
        let mut all_enums: BTreeMap<&str, &EnumDefinition> = BTreeMap::new();
        for (name, def) in &app_state.builtin_enums {
            all_enums.insert(name.as_str(), def);
        }
        for (name, def) in &app_state.user_global_enums {
            all_enums.insert(name.as_str(), def);
        }
        for (name, def) in &app_state.enums {
            all_enums.insert(name.as_str(), def);
        }

        let mut matching = Vec::new();
        let mut other = Vec::new();

        for (name, enum_def) in all_enums {
            // Check if filter matches name case-insensitively
            if !search_query.is_empty() && !name.to_lowercase().contains(&search_query) {
                continue;
            }

            if let Some(variant) = enum_def.variants.get(&self.value) {
                matching.push(EnumListItem::EnumEntry {
                    name: name.to_string(),
                    matching_variant: Some(variant.clone()),
                    is_matching: true,
                });
            } else {
                other.push(EnumListItem::EnumEntry {
                    name: name.to_string(),
                    matching_variant: None,
                    is_matching: false,
                });
            }
        }

        // Build visual list items
        let mut items = Vec::new();
        items.push(EnumListItem::NoneOption);

        if !matching.is_empty() {
            items.extend(matching);
        }

        if !other.is_empty() {
            if items.len() > 1 {
                items.push(EnumListItem::Separator);
            }
            items.extend(other);
        }

        self.filtered_items = items;

        // Adjust selection if it falls out of bounds or lands on a separator
        let len = self.filtered_items.len();
        let mut list_state = self.list_state.borrow_mut();
        if let Some(selected) = list_state.selected() {
            if selected >= len {
                list_state.select(if len > 0 { Some(len - 1) } else { None });
            } else if matches!(
                self.filtered_items.get(selected),
                Some(EnumListItem::Separator)
            ) {
                list_state.select(Some(selected.saturating_sub(1)));
            }
        } else if len > 0 {
            list_state.select(Some(0));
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
        let title = format!(
            " Apply Enum at ${:04X} (val: ${:02X}/{}) ",
            self.address.0, self.value, self.value
        );
        let block = widget::create_dialog_block(&title, theme);

        // Dialog bounds (Centered, adapt size: 50% width with min 60, min height 17)
        let area = utils::centered_rect_adaptive(50, 74, 0, 17, area);
        self.dialog_area.set(area);
        ui_state.active_dialog_area = area;

        f.render_widget(Clear, area);
        f.render_widget(block.clone(), area);

        let inner = block.inner(area);

        let layout = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(3), // Search Box
                Constraint::Min(1),    // List
                Constraint::Length(1), // Footer
            ])
            .split(inner);

        let search_area = layout[0];
        let list_area = layout[1];
        let footer_area = layout[2];

        // 1. Render Search Input
        let mut textarea = self.search_textarea.clone();
        textarea.set_block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(theme.highlight_fg))
                .title(" Search / Filter "),
        );
        textarea.set_style(Style::default().fg(theme.dialog_fg));
        f.render_widget(&textarea, search_area);

        // 2. Render List
        let selected_idx = self.list_state.borrow().selected().unwrap_or(0);
        let mut list_items = Vec::new();

        for (i, item) in self.filtered_items.iter().enumerate() {
            let is_selected = i == selected_idx;
            match item {
                EnumListItem::NoneOption => {
                    let style = if is_selected {
                        Style::default()
                            .bg(theme.selection_bg)
                            .fg(theme.selection_fg)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(theme.dialog_fg)
                    };
                    list_items.push(
                        ListItem::new(Line::from(" <None> (Clear Enum Usage) ")).style(style),
                    );
                }
                EnumListItem::Separator => {
                    list_items.push(ListItem::new(Line::from(Span::styled(
                        " ────────────────────────────────────────────────── ",
                        Style::default().fg(theme.border_inactive),
                    ))));
                }
                EnumListItem::EnumEntry {
                    name,
                    matching_variant,
                    is_matching,
                } => {
                    let name_span = if *is_matching {
                        Span::styled(
                            name.clone(),
                            Style::default()
                                .fg(theme.block_code_fg)
                                .add_modifier(Modifier::BOLD),
                        )
                    } else {
                        Span::styled(name.clone(), Style::default().fg(theme.dialog_fg))
                    };

                    let mut spans = vec![Span::styled("   ", Style::default()), name_span];
                    if let Some(variant) = matching_variant {
                        spans.push(Span::styled(
                            format!(" ({variant})"),
                            Style::default().fg(theme.block_petscii_text_fg),
                        ));
                    }

                    let style = if is_selected {
                        Style::default()
                            .bg(theme.selection_bg)
                            .fg(theme.selection_fg)
                    } else {
                        Style::default()
                    };

                    list_items.push(ListItem::new(Line::from(spans)).style(style));
                }
            }
        }

        let list_block = Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(theme.dialog_border))
            .title(" Available Enums ");
        self.list_area.set(list_block.inner(list_area));
        let list = List::new(list_items).block(list_block);

        let mut list_state_mut = self.list_state.borrow_mut();
        f.render_stateful_widget(list, list_area, &mut list_state_mut);

        f.render_widget(
            Paragraph::new(
                " ↑↓/PgUp/PgDn: Select │ Enter: Apply │ Ctrl+N: New Enum │ Esc: Cancel ",
            )
            .alignment(Alignment::Center)
            .style(Style::default().fg(theme.comment)),
            footer_area,
        );
    }

    fn move_up_by(&mut self, amount: usize) {
        if self.filtered_items.is_empty() {
            return;
        }
        let mut list_state = self.list_state.borrow_mut();
        let selected = list_state.selected().unwrap_or(0);
        let mut next = selected.saturating_sub(amount);
        if matches!(self.filtered_items.get(next), Some(EnumListItem::Separator)) {
            if next > 0 {
                next -= 1;
            } else if next + 1 < self.filtered_items.len() {
                next += 1;
            }
        }
        list_state.select(Some(next));
    }

    fn move_down_by(&mut self, amount: usize) {
        let len = self.filtered_items.len();
        if len == 0 {
            return;
        }
        let mut list_state = self.list_state.borrow_mut();
        let selected = list_state.selected().unwrap_or(0);
        let mut next = selected.saturating_add(amount).min(len - 1);
        if matches!(self.filtered_items.get(next), Some(EnumListItem::Separator)) {
            if next + 1 < len {
                next += 1;
            } else {
                next = next.saturating_sub(1);
            }
        }
        list_state.select(Some(next));
    }

    fn apply_selected(&self) -> WidgetResult {
        let Some(selected) = self.list_state.borrow().selected() else {
            return WidgetResult::Handled;
        };
        match self.filtered_items.get(selected) {
            Some(EnumListItem::NoneOption) => WidgetResult::Action(AppAction::ApplyEnumUsage {
                address: self.address,
                location: self.location,
                enum_name: None,
            }),
            Some(EnumListItem::EnumEntry { name, .. }) => {
                WidgetResult::Action(AppAction::ApplyEnumUsage {
                    address: self.address,
                    location: self.location,
                    enum_name: Some(name.clone()),
                })
            }
            Some(EnumListItem::Separator) | None => WidgetResult::Handled,
        }
    }
}

impl Widget for ApplyEnumDialog {
    fn render(&self, f: &mut Frame, area: Rect, app_state: &AppState, ui_state: &mut UIState) {
        if let Some(sub) = &self.sub_dialog {
            self.render_background(f, area, app_state, ui_state);
            sub.render(f, area, app_state, ui_state);
            return;
        }
        self.render_background(f, area, app_state, ui_state);
    }

    fn refresh(&mut self, app_state: &AppState) {
        self.recalculate_filtered_items(app_state);
    }

    fn handle_input(
        &mut self,
        key: KeyEvent,
        app_state: &mut AppState,
        ui_state: &mut UIState,
    ) -> WidgetResult {
        if let Some(sub) = &mut self.sub_dialog {
            let res = sub.handle_input(key, app_state, ui_state);
            match res {
                WidgetResult::Close => {
                    self.sub_dialog = None;
                    self.recalculate_filtered_items(app_state);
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
            KeyCode::Char('n') if key.modifiers == KeyModifiers::CONTROL => {
                self.sub_dialog = Some(Box::new(EditEnumDialog::new(None, EnumScope::Project)));
                WidgetResult::Handled
            }
            KeyCode::Esc => {
                ui_state.set_status_message("Ready");
                WidgetResult::Close
            }
            KeyCode::Up if key.modifiers == KeyModifiers::empty() => {
                self.move_up_by(1);
                WidgetResult::Handled
            }
            KeyCode::Down if key.modifiers == KeyModifiers::empty() => {
                self.move_down_by(1);
                WidgetResult::Handled
            }
            KeyCode::PageUp => {
                self.move_up_by(10);
                WidgetResult::Handled
            }
            KeyCode::PageDown => {
                self.move_down_by(10);
                WidgetResult::Handled
            }
            KeyCode::Enter => self.apply_selected(),
            _ => {
                // Send input to dynamic filter textarea
                if widget::single_line_textarea_input(&mut self.search_textarea, key) {
                    self.recalculate_filtered_items(app_state);
                    // Focus the first matching enum (or <None> when no enum matches the filter)
                    let default_idx = self.default_selected_index();
                    self.list_state.borrow_mut().select(default_idx);
                }
                WidgetResult::Handled
            }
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
                    self.recalculate_filtered_items(app_state);
                    return WidgetResult::Handled;
                }
                WidgetResult::Action(action) => {
                    self.sub_dialog = None;
                    return WidgetResult::Action(action);
                }
                WidgetResult::Handled | WidgetResult::Ignored => return res,
            }
        }

        let dialog_area = self.dialog_area.get();
        if dialog_area.width == 0 || dialog_area.height == 0 {
            return WidgetResult::Handled;
        }
        match mouse.kind {
            MouseEventKind::ScrollUp => {
                self.last_click.clear();
                self.move_up_by(1);
                WidgetResult::Handled
            }
            MouseEventKind::ScrollDown => {
                self.last_click.clear();
                self.move_down_by(1);
                WidgetResult::Handled
            }
            MouseEventKind::Down(MouseButton::Left) => {
                if !widget::rect_contains(dialog_area, mouse.column, mouse.row) {
                    self.last_click.clear();
                    ui_state.set_status_message("Ready");
                    return WidgetResult::Close;
                }
                let list_area = self.list_area.get();
                if widget::rect_contains(list_area, mouse.column, mouse.row) {
                    let clicked_idx = self
                        .list_state
                        .borrow()
                        .offset()
                        .saturating_add(usize::from(mouse.row.saturating_sub(list_area.y)));
                    if let Some(item) = self.filtered_items.get(clicked_idx)
                        && !matches!(item, EnumListItem::Separator)
                    {
                        self.list_state.borrow_mut().select(Some(clicked_idx));
                        if self.last_click.register(clicked_idx) {
                            return self.apply_selected();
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events;
    use crate::theme::Theme;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Cell as BufferCell;
    use regenerator2000_core::Core;

    #[test]
    fn test_apply_enum_precedence_separator_skipping_and_apply_action() {
        let mut app_state = AppState::new();

        // Builtin enum overridden by local enum with the same name, plus a non-matching enum.
        let mut builtin_def = EnumDefinition {
            name: "Colors".to_string(),
            description: None,
            variants: BTreeMap::new(),
            source_file: None,
        };
        builtin_def.variants.insert(0x00, "OLD_BLACK".to_string());
        app_state
            .builtin_enums
            .insert("Colors".to_string(), builtin_def);

        let mut local_def = EnumDefinition {
            name: "Colors".to_string(),
            description: None,
            variants: BTreeMap::new(),
            source_file: None,
        };
        local_def.variants.insert(0x00, "BLACK".to_string());
        app_state.enums.insert("Colors".to_string(), local_def);

        let mut other_def = EnumDefinition {
            name: "joystick_ports".to_string(),
            description: None,
            variants: BTreeMap::new(),
            source_file: None,
        };
        other_def.variants.insert(0xFF, "ALL_BITS".to_string());
        app_state
            .user_global_enums
            .insert("joystick_ports".to_string(), other_def);

        let mut dialog = ApplyEnumDialog::new(Addr(0x1000), Location::Offset(0), 0x00, &app_state);
        let mut ui_state = UIState::new(Theme::default());

        // Items: [0] NoneOption, [1] Colors (BLACK), [2] Separator, [3] joystick_ports
        assert_eq!(dialog.filtered_items.len(), 4);
        assert_eq!(
            dialog.filtered_items[1],
            EnumListItem::EnumEntry {
                name: "Colors".to_string(),
                matching_variant: Some("BLACK".to_string()),
                is_matching: true,
            }
        );
        assert_eq!(dialog.filtered_items[2], EnumListItem::Separator);

        // Initial selection auto-focuses the first matching enum at index 1 ("Colors").
        assert_eq!(dialog.list_state.borrow().selected(), Some(1));

        // Up from 1 -> 0 (<None>); Down from 0 -> 1; Down from 1 skips Separator (2) -> 3; Up from 3 skips Separator (2) -> 1.
        dialog.handle_input(
            KeyEvent::new(KeyCode::Up, KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.list_state.borrow().selected(), Some(0));

        dialog.handle_input(
            KeyEvent::new(KeyCode::Down, KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.list_state.borrow().selected(), Some(1));

        dialog.handle_input(
            KeyEvent::new(KeyCode::Down, KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.list_state.borrow().selected(), Some(3));

        dialog.handle_input(
            KeyEvent::new(KeyCode::Up, KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.list_state.borrow().selected(), Some(1));

        // Enter on index 1 applies "Colors".
        assert_eq!(
            dialog.handle_input(
                KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
                &mut app_state,
                &mut ui_state,
            ),
            WidgetResult::Action(AppAction::ApplyEnumUsage {
                address: Addr(0x1000),
                location: Location::Offset(0),
                enum_name: Some("Colors".to_string()),
            })
        );

        // Typing "joystick" (which includes 'j' and 'k') filters to joystick_ports and auto-selects index 1.
        for ch in "joystick".chars() {
            dialog.handle_input(
                KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE),
                &mut app_state,
                &mut ui_state,
            );
        }
        assert_eq!(dialog.search_textarea.lines().join(""), "joystick");
        assert_eq!(dialog.list_state.borrow().selected(), Some(1));
        assert_eq!(
            dialog.handle_input(
                KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
                &mut app_state,
                &mut ui_state,
            ),
            WidgetResult::Action(AppAction::ApplyEnumUsage {
                address: Addr(0x1000),
                location: Location::Offset(0),
                enum_name: Some("joystick_ports".to_string()),
            })
        );

        // Render and Ctrl+N sub-dialog lifecycle.
        dialog.handle_input(
            KeyEvent::new(KeyCode::Char('n'), KeyModifiers::CONTROL),
            &mut app_state,
            &mut ui_state,
        );
        assert!(dialog.sub_dialog.is_some());

        let backend = TestBackend::new(80, 24);
        let mut terminal = Terminal::new(backend).expect("creating test terminal should succeed");
        terminal
            .draw(|f| {
                dialog.render(f, f.area(), &app_state, &mut ui_state);
            })
            .expect("drawing ApplyEnumDialog should succeed");

        // Esc closes the sub-dialog first, then a second Esc closes ApplyEnumDialog.
        assert_eq!(
            dialog.handle_input(
                KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
                &mut app_state,
                &mut ui_state,
            ),
            WidgetResult::Handled
        );
        assert!(dialog.sub_dialog.is_none());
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
    fn test_apply_enum_ctrl_n_save_refreshes_filtered_items() {
        let mut core = Core::new();
        core.state
            .load_binary(Addr(0x1000), vec![0xA9, 0x05])
            .expect("loading test binary should succeed");
        let mut ui_state = UIState::new(Theme::default());
        ui_state.active_dialog = Some(Box::new(ApplyEnumDialog::new(
            Addr(0x1000),
            Location::Offset(0),
            0x05,
            &core.state,
        )));

        // Open EditEnumDialog via Ctrl+N, type name "NewEnum", and save via Ctrl+S.
        events::process_key_event(
            &mut core,
            &mut ui_state,
            KeyEvent::new(KeyCode::Char('n'), KeyModifiers::CONTROL),
        );
        for c in "NewEnum".chars() {
            events::process_key_event(
                &mut core,
                &mut ui_state,
                KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE),
            );
        }
        events::process_key_event(
            &mut core,
            &mut ui_state,
            KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL),
        );

        assert!(
            core.state.enums.contains_key("NewEnum"),
            "Expected NewEnum to be saved in AppState"
        );
        assert!(
            ui_state.active_dialog.is_some(),
            "Expected ApplyEnumDialog to remain active after saving sub-dialog"
        );

        // Down from <None> (0) selects "NewEnum" (1) and Enter applies it.
        events::process_key_event(
            &mut core,
            &mut ui_state,
            KeyEvent::new(KeyCode::Down, KeyModifiers::NONE),
        );
        events::process_key_event(
            &mut core,
            &mut ui_state,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        );

        assert_eq!(
            core.state
                .annotations
                .get(Location::Offset(0))
                .and_then(|e| e.enum_usage.as_deref()),
            Some("NewEnum")
        );
    }

    #[test]
    fn test_apply_enum_footer_page_nav_and_mouse() {
        let mut app_state = AppState::new();
        for i in 0..12 {
            app_state.enums.insert(
                format!("ENUM_{i:02}"),
                EnumDefinition {
                    name: format!("ENUM_{i:02}"),
                    description: None,
                    variants: BTreeMap::new(),
                    source_file: None,
                },
            );
        }
        let mut ui_state = UIState::new(Theme::default());
        let mut dialog = ApplyEnumDialog::new(Addr(0x1000), Location::Offset(0), 0, &app_state);

        let backend = TestBackend::new(90, 24);
        let mut terminal = Terminal::new(backend).expect("create test terminal");
        terminal
            .draw(|f| dialog.render(f, f.area(), &app_state, &mut ui_state))
            .expect("render ApplyEnumDialog");

        let rendered: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(BufferCell::symbol)
            .collect();
        assert!(
            rendered.contains("Ctrl+N: New Enum"),
            "ApplyEnumDialog footer must advertise Ctrl+N: {rendered}"
        );

        dialog.handle_input(
            KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert!(
            dialog
                .list_state
                .borrow()
                .selected()
                .is_some_and(|idx| idx >= 10),
            "PageDown must advance selection by at least 10 rows"
        );
        dialog.handle_input(
            KeyEvent::new(KeyCode::PageUp, KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert!(
            dialog
                .list_state
                .borrow()
                .selected()
                .is_some_and(|idx| idx <= 1),
            "PageUp must return selection near top of list"
        );

        // Double-clicking row 0 (<None>) applies enum_name: None.
        let list_area = dialog.list_area.get();
        let click_row0 = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: list_area.x + 2,
            row: list_area.y,
            modifiers: KeyModifiers::NONE,
        };
        assert_eq!(
            dialog.handle_mouse(click_row0, &mut app_state, &mut ui_state),
            WidgetResult::Handled
        );
        assert_eq!(
            dialog.handle_mouse(click_row0, &mut app_state, &mut ui_state),
            WidgetResult::Action(AppAction::ApplyEnumUsage {
                address: Addr(0x1000),
                location: Location::Offset(0),
                enum_name: None,
            })
        );
    }

    #[test]
    fn test_apply_enum_scrolled_list_double_click() {
        let mut app_state = AppState::new();
        for i in 0..20 {
            app_state.enums.insert(
                format!("ENUM_{i:02}"),
                EnumDefinition {
                    name: format!("ENUM_{i:02}"),
                    description: None,
                    variants: BTreeMap::new(),
                    source_file: None,
                },
            );
        }
        let mut ui_state = UIState::new(Theme::default());
        let mut dialog = ApplyEnumDialog::new(Addr(0x1000), Location::Offset(0), 0, &app_state);
        // Select the last item so Ratatui scrolls the list down.
        let last = dialog.filtered_items.len() - 1;
        dialog.list_state.borrow_mut().select(Some(last));

        let mut terminal = Terminal::new(TestBackend::new(90, 16)).expect("create test terminal");
        terminal
            .draw(|f| dialog.render(f, f.area(), &app_state, &mut ui_state))
            .expect("render scrolled ApplyEnumDialog");

        let offset = dialog.list_state.borrow().offset();
        assert!(offset > 0, "list must be scrolled past offset 0");
        let expected_name = match &dialog.filtered_items[offset] {
            EnumListItem::EnumEntry { name, .. } => name.clone(),
            other => panic!("expected EnumEntry at offset {offset}, got {other:?}"),
        };

        let list_area = dialog.list_area.get();
        let click_top_visible = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: list_area.x + 2,
            row: list_area.y,
            modifiers: KeyModifiers::NONE,
        };
        assert_eq!(
            dialog.handle_mouse(click_top_visible, &mut app_state, &mut ui_state),
            WidgetResult::Handled
        );
        assert_eq!(dialog.list_state.borrow().selected(), Some(offset));
        terminal
            .draw(|f| dialog.render(f, f.area(), &app_state, &mut ui_state))
            .expect("re-render scrolled ApplyEnumDialog after first click");
        assert_eq!(dialog.list_state.borrow().offset(), offset);

        assert_eq!(
            dialog.handle_mouse(click_top_visible, &mut app_state, &mut ui_state),
            WidgetResult::Action(AppAction::ApplyEnumUsage {
                address: Addr(0x1000),
                location: Location::Offset(0),
                enum_name: Some(expected_name),
            })
        );
    }
}
