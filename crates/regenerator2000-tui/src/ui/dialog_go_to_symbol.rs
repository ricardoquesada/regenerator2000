//! Modal dialog (`Ctrl+P`) for searching and jumping to defined symbols.

use crate::state::actions::AppAction;
use crate::state::{AppState, ExternalSpace, LabelKind, Location};
use crate::ui::widget::{self, Widget, WidgetResult};
use crate::ui_state::UIState;
use crate::utils;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph};
use std::cell::{Cell, RefCell};

/// Address, display name, jump target, and optional region badge for a non-auto symbol listed in [`GoToSymbolDialog`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolEntry {
    /// Target 6502 address associated with the label.
    pub address: u16,
    /// User or system label name.
    pub name: String,
    /// Exact navigation destination [`Location`] (`Offset`, `External`, or `PreLabel`).
    pub target: Location,
    /// Optional region badge (`"R1"`, `"R1 ext"`, `"R1 pre"`) when the symbol belongs to an explicit region.
    pub badge: Option<String>,
}

struct RawSymbolEntry {
    entry: SymbolEntry,
    lower_name: String,
}

/// Modal quick-jump dialog filtering all non-auto labels in [`AppState`].
pub struct GoToSymbolDialog {
    /// Current incremental filter query typed by the user.
    pub input: String,
    /// Full sorted list of searchable symbols.
    pub all_symbols: Vec<SymbolEntry>,
    all_symbols_lower: Vec<String>,
    all_symbols_addr_hex: Vec<String>,
    /// Subset of [`Self::all_symbols`] matching [`Self::input`].
    pub filtered_symbols: Vec<SymbolEntry>,
    /// Index of the currently highlighted entry in [`Self::filtered_symbols`].
    pub selected_index: usize,
    dialog_area: Cell<Rect>,
    list_area: Cell<Rect>,
    list_state: RefCell<ListState>,
}

impl GoToSymbolDialog {
    /// Creates a new [`GoToSymbolDialog`] populated with all non-auto labels and region pre-labels
    /// in `app_state`.
    #[must_use]
    pub fn new(app_state: &AppState) -> Self {
        let mut entries: Vec<RawSymbolEntry> = Vec::new();
        for (loc, labels) in &app_state.labels {
            let Some(addr) = app_state.location_to_addr(*loc) else {
                continue;
            };
            let badge = match loc {
                Location::Offset(off) => app_state
                    .address_map
                    .region_at_offset(*off)
                    .map(|r| format!("R{}", r.id.0)),
                Location::External {
                    space: ExternalSpace::Isolated(rid),
                    ..
                } => Some(format!("R{} ext", rid.0)),
                Location::External { .. } => None,
                Location::PreLabel(rid) => Some(format!("R{} pre", rid.0)),
            };
            for label in labels {
                if label.kind != LabelKind::Auto {
                    entries.push(RawSymbolEntry {
                        entry: SymbolEntry {
                            address: addr.0,
                            name: label.name.clone(),
                            target: *loc,
                            badge: badge.clone(),
                        },
                        lower_name: label.name.to_lowercase(),
                    });
                }
            }
        }
        // Fallback for `AddressRegion::pre_label` constructed directly on raw `AppState` in tests.
        for region in app_state.address_map.regions() {
            if !app_state
                .labels
                .get(&Location::PreLabel(region.id))
                .is_some_and(|ls| ls.iter().any(|l| l.kind == LabelKind::User))
                && let Some(pre) = region.pre_label.as_deref().filter(|s| !s.is_empty())
                && let Some(phys) = app_state
                    .address_map
                    .checked_physical_addr(region.file_start)
            {
                entries.push(RawSymbolEntry {
                    entry: SymbolEntry {
                        address: phys.0,
                        name: pre.to_string(),
                        target: Location::PreLabel(region.id),
                        badge: Some(format!("R{} pre", region.id.0)),
                    },
                    lower_name: pre.to_lowercase(),
                });
            }
        }
        entries.sort_by(|a, b| {
            a.lower_name
                .cmp(&b.lower_name)
                .then_with(|| a.entry.address.cmp(&b.entry.address))
        });

        let mut all_symbols = Vec::with_capacity(entries.len());
        let mut all_symbols_lower = Vec::with_capacity(entries.len());
        let mut all_symbols_addr_hex = Vec::with_capacity(entries.len());
        for raw in entries {
            all_symbols_addr_hex.push(format!("{:04x}", raw.entry.address));
            all_symbols.push(raw.entry);
            all_symbols_lower.push(raw.lower_name);
        }

        Self {
            input: String::new(),
            filtered_symbols: all_symbols.clone(),
            all_symbols,
            all_symbols_lower,
            all_symbols_addr_hex,
            selected_index: 0,
            dialog_area: Cell::new(Rect::default()),
            list_area: Cell::new(Rect::default()),
            list_state: RefCell::new(ListState::default()),
        }
    }

    fn action_for_entry(entry: &SymbolEntry) -> AppAction {
        AppAction::JumpToLocation(entry.target)
    }

    fn next(&mut self) {
        if !self.filtered_symbols.is_empty() {
            self.selected_index = (self.selected_index + 1) % self.filtered_symbols.len();
        }
    }

    fn previous(&mut self) {
        if !self.filtered_symbols.is_empty() {
            if self.selected_index == 0 {
                self.selected_index = self.filtered_symbols.len() - 1;
            } else {
                self.selected_index -= 1;
            }
        }
    }

    fn update_filter(&mut self) {
        let query = self.input.to_lowercase();
        if query.is_empty() {
            self.filtered_symbols.clone_from(&self.all_symbols);
            self.selected_index = 0;
            return;
        }

        let addr_query = query
            .trim()
            .trim_start_matches('$')
            .trim_start_matches("0x");

        let mut ranked: Vec<(u8, usize)> = self
            .all_symbols_lower
            .iter()
            .zip(&self.all_symbols_addr_hex)
            .enumerate()
            .filter_map(|(idx, (lower_name, addr_hex))| {
                let addr_exact = !addr_query.is_empty() && addr_hex == addr_query;
                let addr_prefix = !addr_query.is_empty() && addr_hex.starts_with(addr_query);
                let addr_substring = !addr_query.is_empty() && addr_hex.contains(addr_query);

                let tier = if lower_name == &query || addr_exact {
                    0
                } else if lower_name.starts_with(&query) || addr_prefix {
                    1
                } else if lower_name.contains(&query) || addr_substring {
                    2
                } else {
                    return None;
                };
                Some((tier, idx))
            })
            .collect();

        ranked.sort_unstable();
        self.filtered_symbols = ranked
            .into_iter()
            .map(|(_, idx)| self.all_symbols[idx].clone())
            .collect();
        self.selected_index = 0;
    }
}

impl Widget for GoToSymbolDialog {
    fn render(&self, f: &mut Frame, area: Rect, _app_state: &AppState, ui_state: &mut UIState) {
        let theme = &ui_state.theme;
        let block = widget::create_dialog_block(" Go to Symbol ", theme);

        let area = utils::centered_rect_adaptive(60, 64, 60, 12, area);
        ui_state.active_dialog_area = area;
        self.dialog_area.set(area);

        f.render_widget(Clear, area);
        f.render_widget(block.clone(), area);

        let inner = block.inner(area);

        let layout = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(3), // Search input (with border)
                Constraint::Min(1),    // Results list
                Constraint::Length(1), // Help / status line
            ])
            .split(inner);

        let input_block = Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(theme.highlight_fg))
            .style(Style::default().bg(theme.highlight_bg));

        let input_widget = Paragraph::new(self.input.clone()).block(input_block).style(
            Style::default()
                .fg(theme.highlight_fg)
                .bg(theme.highlight_bg)
                .add_modifier(Modifier::BOLD),
        );
        f.render_widget(input_widget, layout[0]);

        if layout[0].width > 2 && layout[0].height > 1 {
            let input_width = u16::try_from(widget::display_width(&self.input)).unwrap_or(u16::MAX);
            let cursor_x = layout[0]
                .x
                .saturating_add(1)
                .saturating_add(input_width)
                .min(layout[0].right().saturating_sub(2));
            f.set_cursor_position((cursor_x, layout[0].y + 1));
        }

        if self.filtered_symbols.is_empty() {
            self.list_area.set(Rect::default());
            let msg = if self.input.is_empty() {
                "No symbols defined"
            } else {
                "No matching symbols"
            };
            let empty = Paragraph::new(msg)
                .style(
                    Style::default()
                        .fg(theme.comment)
                        .add_modifier(Modifier::ITALIC),
                )
                .alignment(Alignment::Center);

            let v_layout = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Fill(1),
                    Constraint::Length(1),
                    Constraint::Fill(1),
                ])
                .split(layout[1]);
            f.render_widget(empty, v_layout[1]);
        } else {
            self.list_area.set(layout[1]);
            let items: Vec<ListItem> = self
                .filtered_symbols
                .iter()
                .enumerate()
                .map(|(i, entry)| {
                    let style = if i == self.selected_index {
                        Style::default()
                            .bg(theme.selection_bg)
                            .fg(theme.selection_fg)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(theme.foreground)
                    };
                    let line = if let Some(ref badge) = entry.badge {
                        format!("${:04X}  {}  [{badge}]", entry.address, entry.name)
                    } else {
                        format!("${:04X}  {}", entry.address, entry.name)
                    };
                    ListItem::new(line).style(style)
                })
                .collect();

            let list = List::new(items).highlight_symbol(">> ");
            let mut state = self.list_state.borrow_mut();
            state.select(Some(self.selected_index));
            f.render_stateful_widget(list, layout[1], &mut state);
        }

        let count_text = format!(
            " {}/{} (name or $addr) │ ↑↓: select │ Enter: go │ Esc: close",
            self.filtered_symbols.len(),
            self.all_symbols.len()
        );
        let help = Paragraph::new(count_text).style(Style::default().fg(theme.comment));
        f.render_widget(help, layout[2]);
    }

    fn handle_input(
        &mut self,
        key: KeyEvent,
        _app_state: &mut AppState,
        _ui_state: &mut UIState,
    ) -> WidgetResult {
        match key.code {
            KeyCode::Esc => WidgetResult::Close,
            KeyCode::Enter => {
                if let Some(entry) = self.filtered_symbols.get(self.selected_index) {
                    WidgetResult::Action(Self::action_for_entry(entry))
                } else {
                    WidgetResult::Close
                }
            }
            KeyCode::Char('u') if key.modifiers == KeyModifiers::CONTROL => {
                self.input.clear();
                self.update_filter();
                WidgetResult::Handled
            }
            KeyCode::Char('w') if key.modifiers == KeyModifiers::CONTROL => {
                let trimmed = self.input.trim_end_matches(|c: char| !c.is_alphanumeric());
                let new_len = trimmed
                    .char_indices()
                    .rev()
                    .find(|(_, c)| !c.is_alphanumeric())
                    .map_or(0, |(idx, ch)| idx + ch.len_utf8());
                self.input.truncate(new_len);
                self.update_filter();
                WidgetResult::Handled
            }
            KeyCode::Char('n') if key.modifiers == KeyModifiers::CONTROL => {
                self.next();
                WidgetResult::Handled
            }
            KeyCode::Char('p') if key.modifiers == KeyModifiers::CONTROL => {
                self.previous();
                WidgetResult::Handled
            }
            KeyCode::Char(c)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                self.input.push(c);
                self.update_filter();
                WidgetResult::Handled
            }
            KeyCode::Backspace => {
                self.input.pop();
                self.update_filter();
                WidgetResult::Handled
            }
            KeyCode::Down => {
                self.next();
                WidgetResult::Handled
            }
            KeyCode::Up => {
                self.previous();
                WidgetResult::Handled
            }
            KeyCode::PageDown => {
                if !self.filtered_symbols.is_empty() {
                    self.selected_index =
                        (self.selected_index + 10).min(self.filtered_symbols.len() - 1);
                }
                WidgetResult::Handled
            }
            KeyCode::PageUp => {
                self.selected_index = self.selected_index.saturating_sub(10);
                WidgetResult::Handled
            }
            KeyCode::Home => {
                self.selected_index = 0;
                WidgetResult::Handled
            }
            KeyCode::End => {
                if !self.filtered_symbols.is_empty() {
                    self.selected_index = self.filtered_symbols.len() - 1;
                }
                WidgetResult::Handled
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
        let dialog_area = self.dialog_area.get();
        if dialog_area.width == 0 || dialog_area.height == 0 {
            return WidgetResult::Handled;
        }
        match mouse.kind {
            MouseEventKind::ScrollUp => {
                self.previous();
                WidgetResult::Handled
            }
            MouseEventKind::ScrollDown => {
                self.next();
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
                    let clicked_idx = self.list_state.borrow().offset().saturating_add(rel_row);
                    if let Some(entry) = self.filtered_symbols.get(clicked_idx) {
                        let action = Self::action_for_entry(entry);
                        self.selected_index = clicked_idx;
                        return WidgetResult::Action(action);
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
    use crate::state::{Addr, AppState, Label, LabelType, Location};
    use crate::theme::Theme;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Cell;
    use std::collections::BTreeMap;

    fn create_mock_app() -> AppState {
        let mut app = AppState::new();
        let mut labels = BTreeMap::new();
        labels.insert(
            Location::external_base(Addr(0x1000)),
            vec![Label {
                name: "MainLoop".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::Subroutine,
            }],
        );
        labels.insert(
            Location::external_base(Addr(0x2000)),
            vec![Label {
                name: "DataStart".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::AbsoluteAddress,
            }],
        );
        labels.insert(
            Location::external_base(Addr(0xfffe)),
            vec![Label {
                name: "IRQVector".to_string(),
                kind: LabelKind::System,
                label_type: LabelType::Predefined,
            }],
        );
        app.labels = labels;
        app
    }

    #[test]
    fn test_initialization() {
        let app = create_mock_app();
        let dialog = GoToSymbolDialog::new(&app);
        assert_eq!(dialog.all_symbols.len(), 3);
        assert_eq!(dialog.filtered_symbols.len(), 3);
    }

    #[test]
    fn test_filtering() {
        let app = create_mock_app();
        let mut dialog = GoToSymbolDialog::new(&app);

        dialog.input = "main".to_string();
        dialog.update_filter();
        assert_eq!(dialog.filtered_symbols.len(), 1);
        assert_eq!(dialog.filtered_symbols[0].name, "MainLoop");

        dialog.input = "data".to_string();
        dialog.update_filter();
        assert_eq!(dialog.filtered_symbols.len(), 1);
        assert_eq!(dialog.filtered_symbols[0].name, "DataStart");

        dialog.input = "start".to_string();
        dialog.update_filter();
        assert_eq!(dialog.filtered_symbols.len(), 1);
        assert_eq!(dialog.filtered_symbols[0].name, "DataStart");
    }

    #[test]
    fn test_selection_wrap() {
        let app = create_mock_app();
        let mut dialog = GoToSymbolDialog::new(&app);

        // 3 items: index 0, 1, 2
        dialog.selected_index = 2;

        // Key Down
        let key_down = KeyEvent::from(KeyCode::Down);
        dialog.handle_input(
            key_down,
            &mut AppState::new(),
            &mut UIState::new(Theme::default()),
        );
        assert_eq!(dialog.selected_index, 0);

        // Key Up
        let key_up = KeyEvent::from(KeyCode::Up);
        dialog.handle_input(
            key_up,
            &mut AppState::new(),
            &mut UIState::new(Theme::default()),
        );
        assert_eq!(dialog.selected_index, 2);
    }

    #[test]
    fn test_stateful_scrolling_renders_selected_symbol() {
        let mut app = AppState::new();
        for i in 0..30u16 {
            app.labels.insert(
                Location::external_base(Addr(0x1000 + i)),
                vec![Label {
                    name: format!("Sym_{i:02}"),
                    kind: LabelKind::User,
                    label_type: LabelType::Subroutine,
                }],
            );
        }
        let mut dialog = GoToSymbolDialog::new(&app);
        dialog.selected_index = 29;

        let mut ui_state = UIState::new(Theme::default());
        let backend = TestBackend::new(80, 20);
        let mut terminal = Terminal::new(backend).expect("creating test terminal should succeed");
        terminal
            .draw(|f| {
                let area = f.area();
                dialog.render(f, area, &app, &mut ui_state);
            })
            .expect("drawing GoToSymbolDialog should succeed");

        let rendered: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(Cell::symbol)
            .collect();
        assert!(rendered.contains("Sym_29"));
    }

    #[test]
    fn test_ctrl_and_alt_char_ignored() {
        let app = create_mock_app();
        let mut dialog = GoToSymbolDialog::new(&app);
        let mut app_state = AppState::new();
        let mut ui_state = UIState::new(Theme::default());

        dialog.handle_input(
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
            &mut app_state,
            &mut ui_state,
        );
        dialog.handle_input(
            KeyEvent::new(KeyCode::Char('f'), KeyModifiers::ALT),
            &mut app_state,
            &mut ui_state,
        );
        assert!(dialog.input.is_empty());
    }

    #[test]
    fn test_address_filter_prefix_ranking_and_mouse() {
        let mut app = create_mock_app();
        app.labels.insert(
            Location::external_base(Addr(0xD020)),
            vec![Label {
                name: "VIC_BORDER_COLOR".to_string(),
                kind: LabelKind::System,
                label_type: LabelType::Predefined,
            }],
        );
        app.labels.insert(
            Location::external_base(Addr(0x3000)),
            vec![Label {
                name: "sub_loop_main".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::Subroutine,
            }],
        );
        let mut dialog = GoToSymbolDialog::new(&app);
        let mut ui_state = UIState::new(Theme::default());

        // Hex address filtering (both bare and $-prefixed)
        dialog.input = "d020".to_string();
        dialog.update_filter();
        assert_eq!(dialog.filtered_symbols.len(), 1);
        assert_eq!(dialog.filtered_symbols[0].name, "VIC_BORDER_COLOR");

        dialog.input = "$1000".to_string();
        dialog.update_filter();
        assert_eq!(dialog.filtered_symbols.len(), 1);
        assert_eq!(dialog.filtered_symbols[0].name, "MainLoop");

        // Prefix match ("MainLoop") ranks ahead of substring match ("sub_loop_main")
        dialog.input = "main".to_string();
        dialog.update_filter();
        assert_eq!(dialog.filtered_symbols.len(), 2);
        assert_eq!(dialog.filtered_symbols[0].name, "MainLoop");
        assert_eq!(dialog.filtered_symbols[1].name, "sub_loop_main");

        // Ctrl+U clears query
        dialog.handle_input(
            KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL),
            &mut app,
            &mut ui_state,
        );
        assert!(dialog.input.is_empty());
        assert_eq!(dialog.filtered_symbols.len(), 5);

        // Render and click first item inside list_area
        let backend = TestBackend::new(80, 20);
        let mut terminal = Terminal::new(backend).expect("creating test terminal should succeed");
        terminal
            .draw(|f| dialog.render(f, f.area(), &app, &mut ui_state))
            .expect("drawing GoToSymbolDialog should succeed");

        let list_area = dialog.list_area.get();
        let expected_action = GoToSymbolDialog::action_for_entry(&dialog.filtered_symbols[0]);
        let click_res = dialog.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: list_area.x + 1,
                row: list_area.y,
                modifiers: KeyModifiers::NONE,
            },
            &mut app,
            &mut ui_state,
        );
        assert_eq!(click_res, WidgetResult::Action(expected_action));

        // Clicking outside closes dialog
        assert_eq!(
            dialog.handle_mouse(
                MouseEvent {
                    kind: MouseEventKind::Down(MouseButton::Left),
                    column: 0,
                    row: 0,
                    modifiers: KeyModifiers::NONE,
                },
                &mut app,
                &mut ui_state,
            ),
            WidgetResult::Close
        );
    }
}
