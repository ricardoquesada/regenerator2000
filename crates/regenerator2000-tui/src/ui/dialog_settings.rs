//! Modal dialog for configuring application-wide settings and themes.

use crate::state::AppState;
use crate::theme::Theme;
use crate::ui::widget::{self, Widget, WidgetResult};
use crate::ui_state::UIState;
use crate::utils::{self, PetsciiGlyphSet};
use crossterm::event::{KeyCode, KeyEvent, MouseButton, MouseEvent, MouseEventKind};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::widgets::{Clear, List, ListItem, ListState, Paragraph};
use regenerator2000_core::config::PetsciiGlyphPreference;
use std::cell::Cell;

/// Total number of selectable rows in [`SettingsDialog`].
const SETTINGS_ITEM_COUNT: usize = 11;

#[derive(Debug, Default)]
/// Modal dialog for editing global application settings and choosing the active UI theme.
pub struct SettingsDialog {
    /// Highlighted setting row index (`0..=10`).
    pub selected_index: usize,
    /// Whether the theme picker sub-popup is open.
    pub is_selecting_theme: bool,
    dialog_area: Cell<Rect>,
    row_rects: Cell<[Rect; SETTINGS_ITEM_COUNT]>,
    entropy_dec_area: Cell<Rect>,
    entropy_inc_area: Cell<Rect>,
    theme_dec_area: Cell<Rect>,
    theme_inc_area: Cell<Rect>,
    petscii_glyph_dec_area: Cell<Rect>,
    petscii_glyph_inc_area: Cell<Rect>,
    popup_area: Cell<Rect>,
    popup_offset: Cell<usize>,
}

impl SettingsDialog {
    /// Creates a [`SettingsDialog`] focused on the first setting row.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Advances [`Self::selected_index`] to the next setting row, wrapping around.
    pub fn next(&mut self) {
        self.selected_index = (self.selected_index + 1) % SETTINGS_ITEM_COUNT;
    }

    /// Moves [`Self::selected_index`] to the previous setting row, wrapping around.
    pub fn previous(&mut self) {
        if self.selected_index == 0 {
            self.selected_index = SETTINGS_ITEM_COUNT - 1;
        } else {
            self.selected_index -= 1;
        }
    }

    fn select_theme_index(app_state: &mut AppState, ui_state: &mut UIState, idx: usize) {
        let themes = Theme::all_names();
        let Some(new_theme) = themes.get(idx).cloned() else {
            return;
        };
        app_state.system_config.theme.clone_from(&new_theme);
        ui_state.theme = Theme::from_name(&new_theme);
        let _ = app_state.system_config.save();
    }

    fn cycle_theme(app_state: &mut AppState, ui_state: &mut UIState, delta: isize) {
        let themes = Theme::all_names();
        if themes.is_empty() {
            return;
        }
        let current = app_state.system_config.theme.as_str();
        let idx = themes.iter().position(|t| t == current).unwrap_or(0);
        let len = themes.len();
        let new_idx = if delta < 0 {
            if idx == 0 { len - 1 } else { idx - 1 }
        } else {
            (idx + 1) % len
        };
        Self::select_theme_index(app_state, ui_state, new_idx);
    }

    fn step_entropy(app_state: &mut AppState, delta: f32) {
        app_state.system_config.entropy_threshold =
            (app_state.system_config.entropy_threshold + delta).clamp(0.0, 8.0);
        let _ = app_state.system_config.save();
    }

    fn cycle_petscii_glyph_mode(app_state: &mut AppState, delta: isize) {
        let current = app_state.system_config.petscii_glyph_mode;
        app_state.system_config.petscii_glyph_mode = if delta < 0 {
            current.prev()
        } else {
            current.next()
        };
        let _ = app_state.system_config.save();
    }

    fn toggle_selected_checkbox(&self, app_state: &mut AppState) {
        let toggled = match self.selected_index {
            0 => {
                app_state.system_config.sync_blocks_view =
                    !app_state.system_config.sync_blocks_view;
                true
            }
            1 => {
                app_state.system_config.sync_hex_dump = !app_state.system_config.sync_hex_dump;
                true
            }
            2 => {
                app_state.system_config.sync_sprites_view =
                    !app_state.system_config.sync_sprites_view;
                true
            }
            3 => {
                app_state.system_config.sync_charset_view =
                    !app_state.system_config.sync_charset_view;
                true
            }
            4 => {
                app_state.system_config.sync_bitmap_view =
                    !app_state.system_config.sync_bitmap_view;
                true
            }
            5 => {
                app_state.system_config.open_last_project =
                    !app_state.system_config.open_last_project;
                true
            }
            6 => {
                app_state.system_config.default_is_unexplored =
                    !app_state.system_config.default_is_unexplored;
                true
            }
            7 => {
                app_state.system_config.check_for_updates =
                    !app_state.system_config.check_for_updates;
                true
            }
            _ => false,
        };
        if toggled {
            let _ = app_state.system_config.save();
        }
    }
}

impl Widget for SettingsDialog {
    fn render(&self, f: &mut Frame, area: Rect, app_state: &AppState, ui_state: &mut UIState) {
        let theme = &ui_state.theme;
        let block = widget::create_dialog_block(" Settings ", theme);

        let area = utils::centered_rect_adaptive(50, 66, 40, 19, area);
        ui_state.active_dialog_area = area;
        self.dialog_area.set(area);
        self.row_rects.set([Rect::default(); SETTINGS_ITEM_COUNT]);
        self.entropy_dec_area.set(Rect::default());
        self.entropy_inc_area.set(Rect::default());
        self.theme_dec_area.set(Rect::default());
        self.theme_inc_area.set(Rect::default());
        self.petscii_glyph_dec_area.set(Rect::default());
        self.petscii_glyph_inc_area.set(Rect::default());
        self.popup_area.set(Rect::default());
        f.render_widget(Clear, area);
        f.render_widget(block.clone(), area);

        let inner = block.inner(area);

        let items = vec![
            // Group 1: Sync views (indices 0-4)
            format!(
                "{} Sync Blocks View",
                if app_state.system_config.sync_blocks_view {
                    "[X]"
                } else {
                    "[ ]"
                }
            ),
            format!(
                "{} Sync Hex Dump View",
                if app_state.system_config.sync_hex_dump {
                    "[X]"
                } else {
                    "[ ]"
                }
            ),
            format!(
                "{} Sync Sprites View",
                if app_state.system_config.sync_sprites_view {
                    "[X]"
                } else {
                    "[ ]"
                }
            ),
            format!(
                "{} Sync Charset View",
                if app_state.system_config.sync_charset_view {
                    "[X]"
                } else {
                    "[ ]"
                }
            ),
            format!(
                "{} Sync Bitmap View",
                if app_state.system_config.sync_bitmap_view {
                    "[X]"
                } else {
                    "[ ]"
                }
            ),
            // Group 2: General toggles (indices 5-7)
            format!(
                "{} Open the latest file on startup",
                if app_state.system_config.open_last_project {
                    "[X]"
                } else {
                    "[ ]"
                }
            ),
            format!(
                "{} Default is Unexplored (for new files)",
                if app_state.system_config.default_is_unexplored {
                    "[X]"
                } else {
                    "[ ]"
                }
            ),
            format!(
                "{} Check for updates",
                if app_state.system_config.check_for_updates {
                    "[X]"
                } else {
                    "[ ]"
                }
            ),
            // Group 3: Entropy threshold (index 8)
            format!(
                "Entropy Warning Threshold: < {:.1} >",
                app_state.system_config.entropy_threshold
            ),
            // Group 4: Display (indices 9-10)
            format!("Theme: < {} >", app_state.system_config.theme),
            {
                let mode = app_state.system_config.petscii_glyph_mode;
                if mode == PetsciiGlyphPreference::Auto {
                    let resolved = match ui_state.detected_petscii_glyph_set {
                        PetsciiGlyphSet::Unicode13 => "Unicode 13",
                        PetsciiGlyphSet::BmpFallback => "BMP",
                    };
                    format!("PETSCII Glyphs: < Auto ({resolved}) >")
                } else {
                    format!("PETSCII Glyphs: < {mode} >")
                }
            },
        ];

        // Extra y-offset for visual group separators:
        // Group 1 (0-4), gap, Group 2 (5-7), gap, Group 3 (8), gap, Group 4 (9-10)
        let group_offset = |i: usize| -> u16 {
            match i {
                0..=4 => 0, // Sync views
                5..=7 => 1, // General toggles (1 separator after sync views)
                8 => 2,     // Entropy (2 separators total)
                _ => 3,     // Display: Theme + PETSCII Glyphs (3 separators total)
            }
        };

        let mut rects = [Rect::default(); SETTINGS_ITEM_COUNT];
        for (i, item) in items.into_iter().enumerate() {
            let style = if self.selected_index == i {
                Style::default()
                    .fg(theme.highlight_fg)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.dialog_fg)
            };

            let y = inner.y + 1 + i as u16 + group_offset(i);
            let width = inner.width.saturating_sub(4);
            if y < inner.bottom().saturating_sub(1) && width > 0 {
                let row_rect = Rect::new(inner.x + 2, y, width, 1);
                if i < rects.len() {
                    rects[i] = row_rect;
                }
                if i == 8 {
                    let (dec, inc) = widget::angle_bracket_rects(row_rect, &item);
                    self.entropy_dec_area.set(dec);
                    self.entropy_inc_area.set(inc);
                } else if i == 9 {
                    let (dec, inc) = widget::angle_bracket_rects(row_rect, &item);
                    self.theme_dec_area.set(dec);
                    self.theme_inc_area.set(inc);
                } else if i == 10 {
                    let (dec, inc) = widget::angle_bracket_rects(row_rect, &item);
                    self.petscii_glyph_dec_area.set(dec);
                    self.petscii_glyph_inc_area.set(inc);
                }
                f.render_widget(Paragraph::new(item).style(style), row_rect);
            }
        }
        self.row_rects.set(rects);

        // Footer hint at bottom of inner area
        if inner.height > 1 && inner.width > 0 {
            let footer =
                Paragraph::new(" ↑↓/jk: move │ Space/Enter: toggle │ ←→/hl: adjust │ Esc: close")
                    .style(Style::default().fg(theme.comment));
            f.render_widget(
                footer,
                Rect::new(inner.x, inner.bottom() - 1, inner.width, 1),
            );
        }

        // Theme Selection Popup
        if self.is_selecting_theme {
            let popup_area = utils::centered_rect_adaptive(40, 30, 30, 13, area);
            self.popup_area.set(popup_area);
            ui_state.active_dialog_area = popup_area;
            f.render_widget(Clear, popup_area);
            let block = widget::create_dialog_block(" Select Theme ", theme);

            let themes = Theme::all_names();
            let list_items: Vec<ListItem> = themes
                .iter()
                .map(|t| {
                    let is_selected = *t == app_state.system_config.theme;
                    let style = if is_selected {
                        Style::default()
                            .bg(theme.menu_selected_bg)
                            .fg(theme.menu_selected_fg)
                    } else {
                        Style::default().bg(theme.menu_bg).fg(theme.menu_fg)
                    };
                    ListItem::new(t.as_str()).style(style)
                })
                .collect();

            let selected_idx = themes
                .iter()
                .position(|t| *t == app_state.system_config.theme)
                .unwrap_or(0);

            let mut list_state = ListState::default();
            list_state.select(Some(selected_idx));

            let list = List::new(list_items)
                .block(block)
                .highlight_style(Style::default().add_modifier(Modifier::BOLD));
            f.render_stateful_widget(list, popup_area, &mut list_state);
            self.popup_offset.set(list_state.offset());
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
                if self.is_selecting_theme {
                    self.is_selecting_theme = false;
                    WidgetResult::Handled
                } else {
                    ui_state.set_status_message("Ready");
                    WidgetResult::Close
                }
            }
            KeyCode::Up | KeyCode::Char('k') if key.modifiers.is_empty() => {
                if self.is_selecting_theme {
                    Self::cycle_theme(app_state, ui_state, -1);
                } else {
                    self.previous();
                }
                WidgetResult::Handled
            }
            KeyCode::Down | KeyCode::Char('j') if key.modifiers.is_empty() => {
                if self.is_selecting_theme {
                    Self::cycle_theme(app_state, ui_state, 1);
                } else {
                    self.next();
                }
                WidgetResult::Handled
            }
            KeyCode::Left | KeyCode::Char('h') if key.modifiers.is_empty() => {
                if !self.is_selecting_theme && self.selected_index == 8 {
                    Self::step_entropy(app_state, -0.1);
                } else if !self.is_selecting_theme && self.selected_index == 9 {
                    Self::cycle_theme(app_state, ui_state, -1);
                } else if !self.is_selecting_theme && self.selected_index == 10 {
                    Self::cycle_petscii_glyph_mode(app_state, -1);
                }
                WidgetResult::Handled
            }
            KeyCode::Right | KeyCode::Char('l') if key.modifiers.is_empty() => {
                if !self.is_selecting_theme && self.selected_index == 8 {
                    Self::step_entropy(app_state, 0.1);
                } else if !self.is_selecting_theme && self.selected_index == 9 {
                    Self::cycle_theme(app_state, ui_state, 1);
                } else if !self.is_selecting_theme && self.selected_index == 10 {
                    Self::cycle_petscii_glyph_mode(app_state, 1);
                }
                WidgetResult::Handled
            }
            KeyCode::Enter | KeyCode::Char(' ') => {
                if self.is_selecting_theme {
                    self.is_selecting_theme = false;
                    let _ = app_state.system_config.save();
                    return WidgetResult::Handled;
                }
                if self.selected_index == 9 {
                    self.is_selecting_theme = true;
                    return WidgetResult::Handled;
                }
                if self.selected_index == 10 {
                    Self::cycle_petscii_glyph_mode(app_state, 1);
                    return WidgetResult::Handled;
                }
                self.toggle_selected_checkbox(app_state);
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
        let dialog_area = self.dialog_area.get();
        if dialog_area.width == 0 || dialog_area.height == 0 {
            return WidgetResult::Handled;
        }
        if self.is_selecting_theme {
            match mouse.kind {
                MouseEventKind::ScrollUp => Self::cycle_theme(app_state, ui_state, -1),
                MouseEventKind::ScrollDown => Self::cycle_theme(app_state, ui_state, 1),
                MouseEventKind::Down(MouseButton::Left) => {
                    let popup_area = self.popup_area.get();
                    if widget::is_close_button_click(popup_area, mouse)
                        || !widget::rect_contains(popup_area, mouse.column, mouse.row)
                    {
                        self.is_selecting_theme = false;
                    } else if let Some(idx) =
                        widget::popup_clicked_index(popup_area, self.popup_offset.get(), mouse)
                        && idx < Theme::all_names().len()
                    {
                        Self::select_theme_index(app_state, ui_state, idx);
                        self.is_selecting_theme = false;
                    }
                }
                _ => {}
            }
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
                let rects = self.row_rects.get();
                if let Some(idx) = rects
                    .iter()
                    .position(|&rect| widget::rect_contains(rect, mouse.column, mouse.row))
                {
                    self.selected_index = idx;
                    match idx {
                        0..=7 => self.toggle_selected_checkbox(app_state),
                        8 => {
                            if widget::rect_contains(
                                self.entropy_dec_area.get(),
                                mouse.column,
                                mouse.row,
                            ) {
                                Self::step_entropy(app_state, -0.1);
                            } else if widget::rect_contains(
                                self.entropy_inc_area.get(),
                                mouse.column,
                                mouse.row,
                            ) {
                                Self::step_entropy(app_state, 0.1);
                            }
                        }
                        9 => {
                            if widget::rect_contains(
                                self.theme_dec_area.get(),
                                mouse.column,
                                mouse.row,
                            ) {
                                Self::cycle_theme(app_state, ui_state, -1);
                            } else if widget::rect_contains(
                                self.theme_inc_area.get(),
                                mouse.column,
                                mouse.row,
                            ) {
                                Self::cycle_theme(app_state, ui_state, 1);
                            } else {
                                self.is_selecting_theme = true;
                            }
                        }
                        10 => {
                            if widget::rect_contains(
                                self.petscii_glyph_dec_area.get(),
                                mouse.column,
                                mouse.row,
                            ) {
                                Self::cycle_petscii_glyph_mode(app_state, -1);
                            } else {
                                Self::cycle_petscii_glyph_mode(app_state, 1);
                            }
                        }
                        _ => {}
                    }
                }
                WidgetResult::Handled
            }
            _ => WidgetResult::Handled,
        }
    }

    fn handle_close_click(&mut self) -> WidgetResult {
        if self.is_selecting_theme {
            self.is_selecting_theme = false;
            WidgetResult::Handled
        } else {
            WidgetResult::Close
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Theme;
    use crossterm::event::{KeyEvent, KeyModifiers};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    #[test]
    fn test_settings_dialog_toggles_entropy_and_theme_popup_esc() {
        let mut app_state = AppState::new();
        let mut ui_state = UIState::new(Theme::default());
        let mut dialog = SettingsDialog::new();

        // Toggle index 0 (sync_blocks_view) with Space.
        let initial_sync = app_state.system_config.sync_blocks_view;
        dialog.handle_input(
            KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(app_state.system_config.sync_blocks_view, !initial_sync);

        // Select index 8 (Entropy threshold) and step right/left within [0.0, 8.0].
        dialog.selected_index = 8;
        app_state.system_config.entropy_threshold = 7.95;
        dialog.handle_input(
            KeyEvent::new(KeyCode::Right, KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert!((app_state.system_config.entropy_threshold - 8.0).abs() < f32::EPSILON);

        // Select index 9 (Theme), open popup, render, and verify Esc closes popup first.
        dialog.selected_index = 9;
        dialog.handle_input(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert!(dialog.is_selecting_theme);

        let backend = TestBackend::new(80, 24);
        let mut terminal = Terminal::new(backend).expect("creating test terminal should succeed");
        terminal
            .draw(|f| {
                dialog.render(f, f.area(), &app_state, &mut ui_state);
            })
            .expect("drawing SettingsDialog should succeed");

        assert_eq!(
            dialog.handle_input(
                KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
                &mut app_state,
                &mut ui_state,
            ),
            WidgetResult::Handled
        );
        assert!(!dialog.is_selecting_theme);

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
    fn test_settings_dialog_jkhl_and_mouse() {
        let mut app_state = AppState::new();
        let mut ui_state = UIState::new(Theme::default());
        let mut dialog = SettingsDialog::new();

        let backend = TestBackend::new(80, 24);
        let mut terminal = Terminal::new(backend).expect("creating test terminal should succeed");
        terminal
            .draw(|f| dialog.render(f, f.area(), &app_state, &mut ui_state))
            .expect("drawing SettingsDialog should succeed");

        dialog.handle_input(
            KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.selected_index, 1);
        dialog.handle_input(
            KeyEvent::new(KeyCode::Char('k'), KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.selected_index, 0);

        dialog.selected_index = 8;
        app_state.system_config.entropy_threshold = 5.0;
        dialog.handle_input(
            KeyEvent::new(KeyCode::Char('l'), KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert!((app_state.system_config.entropy_threshold - 5.1).abs() < 0.01);
        dialog.handle_input(
            KeyEvent::new(KeyCode::Char('h'), KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert!((app_state.system_config.entropy_threshold - 5.0).abs() < 0.01);

        // Mouse scroll and outside click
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
        assert_eq!(dialog.selected_index, 9);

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

    #[test]
    fn test_settings_dialog_mouse_clicks_rows_arrows_and_theme_popup() {
        let mut app_state = AppState::new();
        app_state.system_config.entropy_threshold = 5.0;
        let themes = Theme::all_names();
        app_state.system_config.theme = themes[0].clone();
        let mut ui_state = UIState::new(Theme::from_name(&themes[0]));
        let mut dialog = SettingsDialog::new();

        let backend = TestBackend::new(80, 24);
        let mut terminal = Terminal::new(backend).expect("creating test terminal should succeed");
        terminal
            .draw(|f| dialog.render(f, f.area(), &app_state, &mut ui_state))
            .expect("drawing SettingsDialog should succeed");

        let click = |col: u16, row: u16| MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: col,
            row,
            modifiers: KeyModifiers::NONE,
        };

        // Click checkbox row 2 (sync_sprites_view).
        let row2 = dialog.row_rects.get()[2];
        let before_sprites = app_state.system_config.sync_sprites_view;
        dialog.handle_mouse(click(row2.x, row2.y), &mut app_state, &mut ui_state);
        assert_eq!(dialog.selected_index, 2);
        assert_eq!(app_state.system_config.sync_sprites_view, !before_sprites);

        // Click entropy '<' and '>' arrows.
        let dec = dialog.entropy_dec_area.get();
        dialog.handle_mouse(click(dec.x, dec.y), &mut app_state, &mut ui_state);
        assert_eq!(dialog.selected_index, 8);
        assert!((app_state.system_config.entropy_threshold - 4.9).abs() < 0.01);

        let inc = dialog.entropy_inc_area.get();
        dialog.handle_mouse(click(inc.x, inc.y), &mut app_state, &mut ui_state);
        assert!((app_state.system_config.entropy_threshold - 5.0).abs() < 0.01);

        // Click theme '>' arrow cycles to next theme.
        let theme_inc = dialog.theme_inc_area.get();
        dialog.handle_mouse(
            click(theme_inc.x, theme_inc.y),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.selected_index, 9);
        assert_eq!(app_state.system_config.theme, themes[1]);

        // Click theme '<' arrow cycles back to first theme.
        let theme_dec = dialog.theme_dec_area.get();
        dialog.handle_mouse(
            click(theme_dec.x, theme_dec.y),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(app_state.system_config.theme, themes[0]);

        // Click on the Theme label (not arrows) opens the theme selection popup.
        let row9 = dialog.row_rects.get()[9];
        dialog.handle_mouse(click(row9.x, row9.y), &mut app_state, &mut ui_state);
        assert!(dialog.is_selecting_theme);

        terminal
            .draw(|f| dialog.render(f, f.area(), &app_state, &mut ui_state))
            .expect("drawing SettingsDialog with theme popup should succeed");

        // Click outside the popup closes only the popup, not the dialog.
        let res = dialog.handle_mouse(click(0, 0), &mut app_state, &mut ui_state);
        assert_eq!(res, WidgetResult::Handled);
        assert!(!dialog.is_selecting_theme);

        // Re-open popup and click the 2nd visible theme inside popup.
        dialog.handle_mouse(click(row9.x, row9.y), &mut app_state, &mut ui_state);
        assert!(dialog.is_selecting_theme);
        terminal
            .draw(|f| dialog.render(f, f.area(), &app_state, &mut ui_state))
            .expect("re-drawing SettingsDialog with theme popup should succeed");
        let popup = dialog.popup_area.get();
        let expected_idx = dialog.popup_offset.get() + 1;
        let res = dialog.handle_mouse(
            click(popup.x + 1, popup.y + 2),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(res, WidgetResult::Handled);
        assert!(!dialog.is_selecting_theme);
        assert_eq!(app_state.system_config.theme, themes[expected_idx]);

        // Clicking [x] on the Theme popup closes only the popup.
        dialog.handle_mouse(click(row9.x, row9.y), &mut app_state, &mut ui_state);
        assert!(dialog.is_selecting_theme);
        terminal
            .draw(|f| dialog.render(f, f.area(), &app_state, &mut ui_state))
            .expect("draw SettingsDialog with theme popup for [x] close");
        let popup = dialog.popup_area.get();
        assert_eq!(ui_state.active_dialog_area, popup);
        assert_eq!(
            dialog.handle_mouse(
                click(popup.right() - 2, popup.y),
                &mut app_state,
                &mut ui_state
            ),
            WidgetResult::Handled
        );
        assert!(!dialog.is_selecting_theme);
        assert_eq!(dialog.handle_close_click(), WidgetResult::Close);
    }

    #[test]
    fn test_settings_dialog_petscii_glyph_mode_keyboard_and_mouse() {
        let mut app_state = AppState::new();
        let mut ui_state = UIState::new(Theme::default());
        ui_state.detected_petscii_glyph_set = PetsciiGlyphSet::BmpFallback;
        let mut dialog = SettingsDialog::new();

        let backend = TestBackend::new(80, 24);
        let mut terminal = Terminal::new(backend).expect("creating test terminal should succeed");
        terminal
            .draw(|f| dialog.render(f, f.area(), &app_state, &mut ui_state))
            .expect("drawing SettingsDialog should succeed");

        assert_eq!(
            app_state.system_config.petscii_glyph_mode,
            PetsciiGlyphPreference::Auto
        );

        // Keyboard cycling on row 10: Auto -> Unicode13 -> BmpFallback -> Auto.
        dialog.selected_index = 10;
        dialog.handle_input(
            KeyEvent::new(KeyCode::Right, KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(
            app_state.system_config.petscii_glyph_mode,
            PetsciiGlyphPreference::Unicode13
        );
        dialog.handle_input(
            KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(
            app_state.system_config.petscii_glyph_mode,
            PetsciiGlyphPreference::BmpFallback
        );
        dialog.handle_input(
            KeyEvent::new(KeyCode::Left, KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(
            app_state.system_config.petscii_glyph_mode,
            PetsciiGlyphPreference::Unicode13
        );

        // Mouse clicks on '<' and '>' arrows cycle prev/next.
        let click = |col: u16, row: u16| MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: col,
            row,
            modifiers: KeyModifiers::NONE,
        };
        let dec = dialog.petscii_glyph_dec_area.get();
        dialog.handle_mouse(click(dec.x, dec.y), &mut app_state, &mut ui_state);
        assert_eq!(
            app_state.system_config.petscii_glyph_mode,
            PetsciiGlyphPreference::Auto
        );
        let inc = dialog.petscii_glyph_inc_area.get();
        dialog.handle_mouse(click(inc.x, inc.y), &mut app_state, &mut ui_state);
        assert_eq!(
            app_state.system_config.petscii_glyph_mode,
            PetsciiGlyphPreference::Unicode13
        );
    }
}
