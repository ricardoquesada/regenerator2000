//! Modal dialog (`r` on or inside an existing scope) for editing or deleting a routine scope.

use crate::ui::widget::{self, CursorTarget, DialogButton, Widget, WidgetResult};
use crate::ui_state::{AppAction, UIState};
use crate::utils;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph, Wrap};
use regenerator2000_core::state::{
    Addr, AppState, ScopeLabelUpdate, ScopeVarsUpdate, format_scope_vars, parse_scope_vars_input,
};
use std::cell::Cell;
use std::collections::BTreeMap;

/// Interactive fields and buttons in [`ScopeDialog`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeField {
    /// Optional or existing global label at the scope start address.
    Label,
    /// Inclusive 16-bit hexadecimal start address.
    StartAddress,
    /// Inclusive 16-bit hexadecimal end address.
    EndAddress,
    /// Comma-separated scoped zero-page variable aliases (for example, `$FB=src_ptr, $FD=dst_ptr`).
    Variables,
    /// Primary confirmation button (`< Save >`).
    Save,
    /// Scope deletion button (`< Delete Scope >`).
    Delete,
    /// Cancel button (`< Cancel >`).
    Cancel,
}

/// Modal dialog for editing a lexical routine scope's start label, address range, scoped
/// zero-page variable aliases, or removing it.
pub struct ScopeDialog {
    /// Original inclusive start byte offset of the scope being edited.
    pub start_offset: usize,
    /// Label present at `start_offset` when the dialog opened.
    pub initial_label: String,
    /// Scoped zero-page variables present when the dialog opened.
    pub initial_vars: BTreeMap<Addr, String>,
    /// Editable start label text buffer.
    pub label_input: String,
    /// Inclusive hexadecimal 16-bit start address input.
    pub start_address_input: String,
    /// Inclusive hexadecimal 16-bit end address input.
    pub end_address_input: String,
    /// Editable comma-separated zero-page variable aliases (`$FB=src_ptr, $FD=dst_ptr`).
    pub vars_input: String,
    /// Currently focused form field or button.
    pub active_field: ScopeField,
    /// Inline validation error shown when submission fails.
    pub error_message: Option<String>,
    dialog_area: Cell<Rect>,
    label_area: Cell<Rect>,
    start_area: Cell<Rect>,
    end_area: Cell<Rect>,
    vars_area: Cell<Rect>,
    save_btn_area: Cell<Rect>,
    delete_btn_area: Cell<Rect>,
    cancel_btn_area: Cell<Rect>,
}

impl ScopeDialog {
    /// Creates a [`ScopeDialog`] pre-populated with the scope's current runtime bounds, label,
    /// and scoped zero-page variable aliases.
    #[must_use]
    pub fn new(
        start_offset: usize,
        start_addr: Addr,
        end_addr: Addr,
        initial_label: impl Into<String>,
        initial_vars: BTreeMap<Addr, String>,
    ) -> Self {
        let initial_label: String = initial_label.into();
        let vars_input = format_scope_vars(&initial_vars);
        Self {
            start_offset,
            label_input: initial_label.clone(),
            initial_label,
            initial_vars,
            start_address_input: format!("{:04X}", start_addr.0),
            end_address_input: format!("{:04X}", end_addr.0),
            vars_input,
            active_field: ScopeField::Label,
            error_message: None,
            dialog_area: Cell::new(Rect::default()),
            label_area: Cell::new(Rect::default()),
            start_area: Cell::new(Rect::default()),
            end_area: Cell::new(Rect::default()),
            vars_area: Cell::new(Rect::default()),
            save_btn_area: Cell::new(Rect::default()),
            delete_btn_area: Cell::new(Rect::default()),
            cancel_btn_area: Cell::new(Rect::default()),
        }
    }

    const FIELD_ORDER: [ScopeField; 7] = [
        ScopeField::Label,
        ScopeField::StartAddress,
        ScopeField::EndAddress,
        ScopeField::Variables,
        ScopeField::Save,
        ScopeField::Delete,
        ScopeField::Cancel,
    ];

    fn move_focus(&mut self, delta: isize) {
        self.active_field = widget::step_focus(&Self::FIELD_ORDER, self.active_field, delta);
    }

    fn active_text_buffer_mut(&mut self) -> Option<&mut String> {
        match self.active_field {
            ScopeField::Label => Some(&mut self.label_input),
            ScopeField::StartAddress => Some(&mut self.start_address_input),
            ScopeField::EndAddress => Some(&mut self.end_address_input),
            ScopeField::Variables => Some(&mut self.vars_input),
            _ => None,
        }
    }

    #[must_use]
    const fn accepts_char(&self, ch: char) -> bool {
        match self.active_field {
            ScopeField::Label => ch.is_ascii_alphanumeric() || ch == '_',
            ScopeField::StartAddress | ScopeField::EndAddress => {
                ch.is_ascii_hexdigit() || ch == '$'
            }
            ScopeField::Variables => {
                ch.is_ascii_alphanumeric() || matches!(ch, '_' | '$' | '=' | ',' | ';' | ' ')
            }
            _ => false,
        }
    }

    #[must_use]
    const fn max_field_len(&self) -> usize {
        match self.active_field {
            ScopeField::Label => 64,
            ScopeField::StartAddress | ScopeField::EndAddress => 5,
            ScopeField::Variables => 256,
            _ => 0,
        }
    }

    fn try_submit(&mut self, app_state: &AppState) -> WidgetResult {
        let start_addr = match widget::parse_hex_u16(&self.start_address_input, "Start Address") {
            Ok(v) => Addr(v),
            Err(err) => {
                self.error_message = Some(err);
                return WidgetResult::Handled;
            }
        };
        let end_addr = match widget::parse_hex_u16(&self.end_address_input, "End Address") {
            Ok(v) => Addr(v),
            Err(err) => {
                self.error_message = Some(err);
                return WidgetResult::Handled;
            }
        };

        let new_start = match app_state.resolve_addr_in_same_space(self.start_offset, start_addr) {
            Ok(off) => off,
            Err(err) => {
                self.error_message = Some(err);
                return WidgetResult::Handled;
            }
        };
        let new_end = match app_state.resolve_addr_in_same_space(self.start_offset, end_addr) {
            Ok(off) => off,
            Err(err) => {
                self.error_message = Some(err);
                return WidgetResult::Handled;
            }
        };

        let trimmed_label = self.label_input.trim();
        let label_update = if trimmed_label == self.initial_label.trim() {
            ScopeLabelUpdate::Unchanged
        } else if trimmed_label.is_empty() {
            ScopeLabelUpdate::Set(None)
        } else {
            ScopeLabelUpdate::Set(Some(trimmed_label.to_string()))
        };

        let parsed_vars = match parse_scope_vars_input(&self.vars_input) {
            Ok(v) => v,
            Err(err) => {
                self.error_message = Some(err);
                return WidgetResult::Handled;
            }
        };
        let vars_update = if parsed_vars == self.initial_vars {
            ScopeVarsUpdate::Unchanged
        } else {
            ScopeVarsUpdate::Set(parsed_vars)
        };

        if let Err(err) = app_state.create_update_scope_command(
            self.start_offset,
            new_start,
            new_end,
            &label_update,
            &vars_update,
        ) {
            self.error_message = Some(err);
            return WidgetResult::Handled;
        }

        WidgetResult::Action(AppAction::UpdateScope {
            old_start: self.start_offset,
            new_start,
            new_end,
            label_update,
            vars_update,
        })
    }

    fn render_buttons(&self, f: &mut Frame, area: Rect, ui_state: &UIState) {
        let theme = &ui_state.theme;
        let buttons = [
            DialogButton {
                label: " < Save > ",
                active: self.active_field == ScopeField::Save,
                focused_fg: theme.highlight_fg,
                unfocused_fg: theme.dialog_fg,
            },
            DialogButton {
                label: " < Delete Scope > ",
                active: self.active_field == ScopeField::Delete,
                focused_fg: theme.error_fg,
                unfocused_fg: theme.error_fg,
            },
            DialogButton {
                label: " < Cancel > ",
                active: self.active_field == ScopeField::Cancel,
                focused_fg: theme.highlight_fg,
                unfocused_fg: theme.dialog_fg,
            },
        ];
        let rects =
            widget::render_dialog_buttons(f, area, ui_state, &buttons, Alignment::Center, "   ");
        self.save_btn_area
            .set(rects.first().copied().unwrap_or_default());
        self.delete_btn_area
            .set(rects.get(1).copied().unwrap_or_default());
        self.cancel_btn_area
            .set(rects.get(2).copied().unwrap_or_default());
    }
}

impl Widget for ScopeDialog {
    fn render(&self, f: &mut Frame, area: Rect, _app_state: &AppState, ui_state: &mut UIState) {
        let theme = &ui_state.theme;
        let block = widget::create_dialog_block(" Edit Routine (Scope) ", theme);
        let dialog_height = if self.error_message.is_some() { 10 } else { 9 };
        let area = utils::centered_rect_adaptive(60, 66, 0, dialog_height, area);
        self.dialog_area.set(area);
        ui_state.active_dialog_area = area;

        let inner = block.inner(area);
        f.render_widget(Clear, area);
        f.render_widget(block, area);

        let field_style = |field: ScopeField| {
            if self.active_field == field {
                Style::default()
                    .fg(theme.highlight_fg)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.dialog_fg)
            }
        };

        let error_rows = if self.error_message.is_some() { 2 } else { 1 };
        let layout = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(1),
                Constraint::Length(1),
                Constraint::Length(1),
                Constraint::Length(1),
                Constraint::Length(1),
                Constraint::Length(1),
                Constraint::Length(error_rows),
                Constraint::Min(0),
            ])
            .split(inner);

        self.label_area.set(layout[0]);
        self.start_area.set(layout[1]);
        self.end_area.set(layout[2]);
        self.vars_area.set(layout[3]);

        let mut cursor_target: Option<CursorTarget> = None;

        let displayed_label =
            if self.label_input.is_empty() && self.active_field != ScopeField::Label {
                "<none>"
            } else {
                self.label_input.as_str()
            };
        f.render_widget(
            Paragraph::new(Line::from(vec![
                Span::raw("Label:           "),
                Span::styled(displayed_label, field_style(ScopeField::Label)),
            ])),
            layout[0],
        );
        if self.active_field == ScopeField::Label {
            let len = u16::try_from(self.label_input.chars().count()).unwrap_or(64);
            cursor_target = Some(CursorTarget {
                row_area: layout[0],
                col_offset: 17u16.saturating_add(len),
            });
        }

        f.render_widget(
            Paragraph::new(Line::from(vec![
                Span::raw("Start Address:   $"),
                Span::styled(
                    format!("{:<6}", self.start_address_input),
                    field_style(ScopeField::StartAddress),
                ),
                Span::styled(" (inclusive)", Style::default().fg(theme.comment)),
            ])),
            layout[1],
        );
        if self.active_field == ScopeField::StartAddress {
            let len = u16::try_from(self.start_address_input.chars().count()).unwrap_or(5);
            cursor_target = Some(CursorTarget {
                row_area: layout[1],
                col_offset: 18u16.saturating_add(len),
            });
        }

        f.render_widget(
            Paragraph::new(Line::from(vec![
                Span::raw("End Address:     $"),
                Span::styled(
                    format!("{:<6}", self.end_address_input),
                    field_style(ScopeField::EndAddress),
                ),
                Span::styled(" (inclusive)", Style::default().fg(theme.comment)),
            ])),
            layout[2],
        );
        if self.active_field == ScopeField::EndAddress {
            let len = u16::try_from(self.end_address_input.chars().count()).unwrap_or(5);
            cursor_target = Some(CursorTarget {
                row_area: layout[2],
                col_offset: 18u16.saturating_add(len),
            });
        }

        const VARS_PREFIX_WIDTH: u16 = 17;
        let max_vars_cols = layout[3].width.saturating_sub(VARS_PREFIX_WIDTH + 1) as usize;
        let (displayed_vars, visible_vars_len) =
            if self.vars_input.is_empty() && self.active_field != ScopeField::Variables {
                ("<none> ($FB=src_ptr)", 0usize)
            } else if max_vars_cols > 0 && self.vars_input.chars().count() > max_vars_cols {
                let total_chars = self.vars_input.chars().count();
                let skip = total_chars - max_vars_cols;
                let byte_start = self
                    .vars_input
                    .char_indices()
                    .nth(skip)
                    .map_or(0, |(idx, _)| idx);
                (&self.vars_input[byte_start..], max_vars_cols)
            } else {
                (self.vars_input.as_str(), self.vars_input.chars().count())
            };
        let vars_style = if self.vars_input.is_empty() && self.active_field != ScopeField::Variables
        {
            Style::default().fg(theme.comment)
        } else {
            field_style(ScopeField::Variables)
        };
        f.render_widget(
            Paragraph::new(Line::from(vec![
                Span::raw("ZP Vars:         "),
                Span::styled(displayed_vars, vars_style),
            ])),
            layout[3],
        );
        if self.active_field == ScopeField::Variables {
            let len = u16::try_from(visible_vars_len).unwrap_or(256);
            cursor_target = Some(CursorTarget {
                row_area: layout[3],
                col_offset: VARS_PREFIX_WIDTH.saturating_add(len),
            });
        }

        self.render_buttons(f, layout[5], ui_state);

        let footer = if let Some(ref err) = self.error_message {
            Line::from(Span::styled(
                err.as_str(),
                Style::default().fg(theme.error_fg),
            ))
        } else {
            Line::from(Span::styled(
                "Tab/Arrows: Navigate | Enter: Apply | Esc: Cancel",
                Style::default().fg(theme.comment),
            ))
        };
        f.render_widget(Paragraph::new(footer).wrap(Wrap { trim: true }), layout[6]);

        widget::place_dialog_cursor(f, cursor_target);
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
            KeyCode::Tab | KeyCode::Down => {
                self.move_focus(1);
                WidgetResult::Handled
            }
            KeyCode::BackTab | KeyCode::Up => {
                self.move_focus(-1);
                WidgetResult::Handled
            }
            KeyCode::Left => {
                if matches!(
                    self.active_field,
                    ScopeField::Save | ScopeField::Delete | ScopeField::Cancel
                ) {
                    self.move_focus(-1);
                }
                WidgetResult::Handled
            }
            KeyCode::Right => {
                if matches!(
                    self.active_field,
                    ScopeField::Save | ScopeField::Delete | ScopeField::Cancel
                ) {
                    self.move_focus(1);
                }
                WidgetResult::Handled
            }
            KeyCode::Char(' ') => match self.active_field {
                ScopeField::Variables => {
                    if self.vars_input.len() < self.max_field_len() {
                        self.vars_input.push(' ');
                        self.error_message = None;
                    }
                    WidgetResult::Handled
                }
                ScopeField::Save => self.try_submit(app_state),
                ScopeField::Delete => WidgetResult::Action(AppAction::RemoveScope),
                ScopeField::Cancel => {
                    ui_state.set_status_message("Ready");
                    WidgetResult::Close
                }
                _ => WidgetResult::Handled,
            },
            KeyCode::Enter => match self.active_field {
                ScopeField::Cancel => {
                    ui_state.set_status_message("Ready");
                    WidgetResult::Close
                }
                ScopeField::Delete => WidgetResult::Action(AppAction::RemoveScope),
                _ => self.try_submit(app_state),
            },
            KeyCode::Char('u') if key.modifiers == KeyModifiers::CONTROL => {
                if let Some(buf) = self.active_text_buffer_mut() {
                    buf.clear();
                    self.error_message = None;
                }
                WidgetResult::Handled
            }
            KeyCode::Backspace => {
                if let Some(buf) = self.active_text_buffer_mut() {
                    buf.pop();
                    self.error_message = None;
                }
                WidgetResult::Handled
            }
            KeyCode::Char(c)
                if key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT =>
            {
                if self.accepts_char(c) {
                    let max_len = self.max_field_len();
                    if let Some(buf) = self.active_text_buffer_mut()
                        && buf.len() < max_len
                    {
                        buf.push(c);
                        self.error_message = None;
                    }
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
        let dialog_area = self.dialog_area.get();
        if dialog_area.width == 0
            || dialog_area.height == 0
            || !matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left))
        {
            return WidgetResult::Handled;
        }
        if !widget::rect_contains(dialog_area, mouse.column, mouse.row) {
            ui_state.set_status_message("Ready");
            return WidgetResult::Close;
        }
        if widget::rect_contains(self.label_area.get(), mouse.column, mouse.row) {
            self.active_field = ScopeField::Label;
        } else if widget::rect_contains(self.start_area.get(), mouse.column, mouse.row) {
            self.active_field = ScopeField::StartAddress;
        } else if widget::rect_contains(self.end_area.get(), mouse.column, mouse.row) {
            self.active_field = ScopeField::EndAddress;
        } else if widget::rect_contains(self.vars_area.get(), mouse.column, mouse.row) {
            self.active_field = ScopeField::Variables;
        } else if widget::rect_contains(self.save_btn_area.get(), mouse.column, mouse.row) {
            self.active_field = ScopeField::Save;
            return self.try_submit(app_state);
        } else if widget::rect_contains(self.delete_btn_area.get(), mouse.column, mouse.row) {
            self.active_field = ScopeField::Delete;
            return WidgetResult::Action(AppAction::RemoveScope);
        } else if widget::rect_contains(self.cancel_btn_area.get(), mouse.column, mouse.row) {
            self.active_field = ScopeField::Cancel;
            ui_state.set_status_message("Ready");
            return WidgetResult::Close;
        }
        WidgetResult::Handled
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::scoped_input::test_support::{DialogHarness, render_widget_text};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::layout::Position;
    use regenerator2000_core::state::{
        AddressRegion, BlockType, LabelLocality, Location, RegionId, RegionKind,
    };

    #[test]
    fn test_scope_dialog_edit_label_range_ctrl_u_delete_cancel_and_noop() {
        let mut app_state = AppState::new();
        app_state
            .load_binary(Addr(0x0800), vec![0xEA; 0x20])
            .expect("load fixture");
        app_state.block_types = vec![BlockType::Code; 0x20];
        app_state
            .create_add_scope_command(0x04, 0x08)
            .expect("add scope")
            .command
            .apply(&mut app_state);

        let mut h = DialogHarness::new(
            ScopeDialog::new(
                0x04,
                Addr(0x0804),
                Addr(0x0808),
                "scope_0804",
                BTreeMap::new(),
            ),
            app_state,
        );

        // Unchanged submit emits UpdateScope with ScopeLabelUpdate::Unchanged and ScopeVarsUpdate::Unchanged.
        assert_eq!(
            h.key(KeyCode::Enter),
            WidgetResult::Action(AppAction::UpdateScope {
                old_start: 0x04,
                new_start: 0x04,
                new_end: 0x08,
                label_update: ScopeLabelUpdate::Unchanged,
                vars_update: ScopeVarsUpdate::Unchanged,
            })
        );

        // Ctrl+U clears label, typing replaces it, Tab moves to Start/End addresses and ZP Vars.
        h.key_mod(KeyCode::Char('u'), KeyModifiers::CONTROL);
        assert_eq!(h.dialog.label_input, "");
        h.type_str("my_sub");
        h.key(KeyCode::Tab);
        assert_eq!(h.dialog.active_field, ScopeField::StartAddress);
        h.key_mod(KeyCode::Char('u'), KeyModifiers::CONTROL);
        h.type_str("0802");
        h.key(KeyCode::Tab);
        assert_eq!(h.dialog.active_field, ScopeField::EndAddress);
        h.key_mod(KeyCode::Char('u'), KeyModifiers::CONTROL);
        h.type_str("080A");
        h.key(KeyCode::Tab);
        assert_eq!(h.dialog.active_field, ScopeField::Variables);
        h.type_str("$FB=src_ptr, $FD=dst_ptr");

        assert_eq!(
            h.key(KeyCode::Enter),
            WidgetResult::Action(AppAction::UpdateScope {
                old_start: 0x04,
                new_start: 0x02,
                new_end: 0x0A,
                label_update: ScopeLabelUpdate::Set(Some("my_sub".to_string())),
                vars_update: ScopeVarsUpdate::Set(BTreeMap::from([
                    (Addr(0x00FB), "src_ptr".to_string()),
                    (Addr(0x00FD), "dst_ptr".to_string()),
                ])),
            })
        );

        // Delete Scope button emits AppAction::RemoveScope and closes_dialog() is true.
        h.key(KeyCode::Tab);
        assert_eq!(h.dialog.active_field, ScopeField::Save);
        h.key(KeyCode::Right);
        assert_eq!(h.dialog.active_field, ScopeField::Delete);
        let del = h.key(KeyCode::Enter);
        assert_eq!(del, WidgetResult::Action(AppAction::RemoveScope));
        assert!(AppAction::RemoveScope.closes_dialog());

        // Cancel button and Esc close cleanly.
        h.key(KeyCode::Right);
        assert_eq!(h.dialog.active_field, ScopeField::Cancel);
        assert_eq!(h.key(KeyCode::Enter), WidgetResult::Close);
        assert_eq!(h.key(KeyCode::Esc), WidgetResult::Close);
    }

    #[test]
    fn test_scope_dialog_validation_errors_and_relocated_region_support() {
        let mut app_state = AppState::new();
        app_state
            .load_binary(Addr(0x0800), vec![0xEA; 0x30])
            .expect("load fixture");
        app_state.block_types = vec![BlockType::Code; 0x30];
        app_state
            .create_add_region_command(AddressRegion {
                id: RegionId(1),
                file_start: 0x10,
                file_end: 0x20,
                kind: RegionKind::Relocated {
                    runtime_origin: Addr(0x0334),
                },
                name: None,
                pre_label: None,
                disallow_inward: false,
                disallow_outward: false,
            })
            .expect("add R1")
            .apply(&mut app_state);
        app_state
            .create_add_scope_command(0x12, 0x16)
            .expect("add R1 scope")
            .command
            .apply(&mut app_state);
        app_state
            .create_add_scope_command(0x1A, 0x1E)
            .expect("add R1 second scope")
            .command
            .apply(&mut app_state);
        app_state
            .create_set_user_label_command_at(
                Location::Offset(0x02),
                "taken_lbl",
                LabelLocality::Global,
            )
            .expect("add taken label")
            .apply(&mut app_state);

        let mut h = DialogHarness::new(
            ScopeDialog::new(
                0x12,
                Addr(0x0336),
                Addr(0x033A),
                "scope_0336",
                BTreeMap::new(),
            ),
            app_state,
        );

        // Empty Start Address
        h.dialog.start_address_input.clear();
        assert_eq!(h.key(KeyCode::Enter), WidgetResult::Handled);
        assert!(
            h.dialog
                .error_message
                .as_deref()
                .is_some_and(|e| e.contains("cannot be empty")),
            "expected empty Start Address error: {:?}",
            h.dialog.error_message
        );

        // Outside R1 bounds ($0334..=$0343)
        h.dialog.start_address_input = "0333".to_string();
        assert_eq!(h.key(KeyCode::Enter), WidgetResult::Handled);
        assert!(
            h.dialog
                .error_message
                .as_deref()
                .is_some_and(|e| e.contains("outside region R1")),
            "expected region bounds error: {:?}",
            h.dialog.error_message
        );

        // Inverted range
        h.dialog.start_address_input = "033B".to_string();
        h.dialog.end_address_input = "033A".to_string();
        assert_eq!(h.key(KeyCode::Enter), WidgetResult::Handled);
        assert!(
            h.dialog
                .error_message
                .as_deref()
                .is_some_and(|e| e.contains("invalid")),
            "expected inverted range error: {:?}",
            h.dialog.error_message
        );

        // Overlap with second scope at [0x1A..=0x1E] -> $033E..=$0342
        h.dialog.start_address_input = "0336".to_string();
        h.dialog.end_address_input = "033E".to_string();
        assert_eq!(h.key(KeyCode::Enter), WidgetResult::Handled);
        assert!(
            h.dialog
                .error_message
                .as_deref()
                .is_some_and(|e| e.contains("overlaps")),
            "expected overlap error: {:?}",
            h.dialog.error_message
        );

        // Duplicate label collision
        h.dialog.end_address_input = "033C".to_string();
        h.dialog.label_input = "taken_lbl".to_string();
        assert_eq!(h.key(KeyCode::Enter), WidgetResult::Handled);
        assert!(
            h.dialog
                .error_message
                .as_deref()
                .is_some_and(|e| e.contains("already exists")),
            "expected duplicate label error: {:?}",
            h.dialog.error_message
        );

        // Valid edit inside R1 resolves cleanly to physical offsets inside R1.
        h.dialog.label_input = "drive_stub".to_string();
        assert_eq!(
            h.key(KeyCode::Enter),
            WidgetResult::Action(AppAction::UpdateScope {
                old_start: 0x12,
                new_start: 0x12,
                new_end: 0x18,
                label_update: ScopeLabelUpdate::Set(Some("drive_stub".to_string())),
                vars_update: ScopeVarsUpdate::Unchanged,
            })
        );
    }

    #[test]
    fn test_scope_dialog_cursor_positions_and_80x24_fit() {
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).expect("create 80x24 terminal");
        let mut app_state = AppState::new();
        app_state
            .load_binary(Addr(0x0800), vec![0xEA; 0x20])
            .expect("load fixture");

        let mut h = DialogHarness::new(
            ScopeDialog::new(
                0x04,
                Addr(0x0804),
                Addr(0x0808),
                "init_irq",
                BTreeMap::from([(Addr(0x00FB), "src_ptr".to_string())]),
            ),
            app_state,
        );

        for (field, row_offset, prefix_and_len) in [
            (ScopeField::Label, 1u16, 17u16 + 8),
            (ScopeField::StartAddress, 2u16, 18u16 + 4),
            (ScopeField::EndAddress, 3u16, 18u16 + 4),
            (ScopeField::Variables, 4u16, 17u16 + 11),
        ] {
            h.dialog.active_field = field;
            terminal
                .draw(|f| h.dialog.render(f, f.area(), &h.app_state, &mut h.ui_state))
                .expect("draw ScopeDialog on 80x24");
            let area = h.ui_state.active_dialog_area;
            assert_eq!(area.height, 9, "ScopeDialog height must stay compact");
            let expected = Position::new(area.x + 1 + prefix_and_len, area.y + row_offset);
            assert_eq!(
                terminal
                    .get_cursor_position()
                    .expect("cursor in ScopeDialog"),
                expected,
                "Cursor position mismatch for {field:?}"
            );
        }

        let rendered = render_widget_text(&h.dialog, &h.app_state, &mut h.ui_state);
        assert!(rendered.contains("Edit Routine (Scope)"), "{rendered}");
        assert!(rendered.contains("Label:           init_irq"), "{rendered}");
        assert!(
            rendered.contains("Start Address:   $0804   (inclusive)"),
            "{rendered}"
        );
        assert!(
            rendered.contains("End Address:     $0808   (inclusive)"),
            "{rendered}"
        );
        assert!(
            rendered.contains("Tab/Arrows: Navigate | Enter: Apply | Esc: Cancel"),
            "{rendered}"
        );
    }

    #[test]
    fn test_scope_dialog_mouse_focus_buttons_and_outside_close() {
        let mut app_state = AppState::new();
        app_state
            .load_binary(Addr(0x0800), vec![0xEA; 0x20])
            .expect("load fixture");
        app_state.block_types = vec![BlockType::Code; 0x20];
        app_state
            .create_add_scope_command(0x04, 0x08)
            .expect("add scope")
            .command
            .apply(&mut app_state);

        let mut h = DialogHarness::new(
            ScopeDialog::new(
                0x04,
                Addr(0x0804),
                Addr(0x0808),
                "init_irq",
                BTreeMap::new(),
            ),
            app_state,
        );
        h.render();

        let click = |col: u16, row: u16| MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: col,
            row,
            modifiers: KeyModifiers::NONE,
        };

        let start_area = h.dialog.start_area.get();
        assert_eq!(
            h.mouse(click(start_area.x, start_area.y)),
            WidgetResult::Handled
        );
        assert_eq!(h.dialog.active_field, ScopeField::StartAddress);

        let end_area = h.dialog.end_area.get();
        assert_eq!(
            h.mouse(click(end_area.x, end_area.y)),
            WidgetResult::Handled
        );
        assert_eq!(h.dialog.active_field, ScopeField::EndAddress);

        let label_area = h.dialog.label_area.get();
        assert_eq!(
            h.mouse(click(label_area.x, label_area.y)),
            WidgetResult::Handled
        );
        assert_eq!(h.dialog.active_field, ScopeField::Label);

        let save_btn = h.dialog.save_btn_area.get();
        assert_eq!(
            h.mouse(click(save_btn.x, save_btn.y)),
            WidgetResult::Action(AppAction::UpdateScope {
                old_start: 0x04,
                new_start: 0x04,
                new_end: 0x08,
                label_update: ScopeLabelUpdate::Unchanged,
                vars_update: ScopeVarsUpdate::Unchanged,
            })
        );

        let del_btn = h.dialog.delete_btn_area.get();
        assert_eq!(
            h.mouse(click(del_btn.x, del_btn.y)),
            WidgetResult::Action(AppAction::RemoveScope)
        );

        let cancel_btn = h.dialog.cancel_btn_area.get();
        assert_eq!(
            h.mouse(click(cancel_btn.x, cancel_btn.y)),
            WidgetResult::Close
        );
        assert_eq!(h.mouse(click(0, 0)), WidgetResult::Close);
    }
}
