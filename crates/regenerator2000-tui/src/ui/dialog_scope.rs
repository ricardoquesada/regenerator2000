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
use std::fmt::Write as _;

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

/// Returns the byte offset of the `char_idx`-th character in `s`, or `s.len()` when
/// `char_idx >= s.chars().count()`.
#[must_use]
fn char_to_byte_index(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map_or(s.len(), |(byte_idx, _)| byte_idx)
}

struct VisibleTextWindow<'text> {
    slice: &'text str,
    scroll: usize,
    cursor_col: usize,
}

/// Computes the visible horizontal slice of `text` for a viewport of `max_cols` cells,
/// keeping `cursor` inside the viewport while minimizing scroll jumps from `prev_scroll`.
#[must_use]
fn visible_text_window(
    text: &str,
    cursor: usize,
    prev_scroll: usize,
    max_cols: usize,
) -> VisibleTextWindow<'_> {
    let total_chars = text.chars().count();
    let cursor = cursor.min(total_chars);
    if max_cols == 0 || total_chars <= max_cols {
        return VisibleTextWindow {
            slice: text,
            scroll: 0,
            cursor_col: cursor,
        };
    }
    let max_scroll = total_chars - max_cols;
    let mut scroll = prev_scroll.min(max_scroll);
    if cursor < scroll {
        scroll = cursor;
    } else if cursor > scroll + max_cols {
        scroll = cursor - max_cols;
    }
    let start_byte = char_to_byte_index(text, scroll);
    let end_byte = char_to_byte_index(text, (scroll + max_cols).min(total_chars));
    VisibleTextWindow {
        slice: &text[start_byte..end_byte],
        scroll,
        cursor_col: cursor - scroll,
    }
}

/// Formats the persistent helper line shown beneath the `ZP Vars` input field.
///
/// When zero-page addresses are referenced inside the scope, lists them (capping long lists
/// so the hint fits a single 80-column dialog row) and embeds them in a two-variable
/// comma-separated syntax example.
#[must_use]
fn format_zp_vars_hint(used_zp: &[Addr]) -> String {
    const MAX_LISTED_ZP: usize = 5;
    if used_zp.is_empty() {
        return "  Format: $FB=src_ptr, $FD=dst_ptr (comma-separated)".to_string();
    }

    let mut out = String::from("  Used ZP: ");
    for (idx, addr) in used_zp.iter().take(MAX_LISTED_ZP).enumerate() {
        if idx > 0 {
            out.push_str(", ");
        }
        let _ = write!(out, "${:02X}", addr.0);
    }
    if used_zp.len() > MAX_LISTED_ZP {
        let _ = write!(out, " +{}", used_zp.len() - MAX_LISTED_ZP);
    }

    let ex1 = used_zp[0].0;
    let ex2 = used_zp
        .get(1)
        .map_or(if ex1 == 0x00FD { 0x00FE } else { 0x00FD }, |a| a.0);
    let _ = write!(out, "  (e.g. ${ex1:02X}=a, ${ex2:02X}=b)");
    out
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
    label_cursor: usize,
    start_address_cursor: usize,
    end_address_cursor: usize,
    vars_cursor: usize,
    label_scroll: Cell<usize>,
    vars_scroll: Cell<usize>,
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
    const LABEL_PREFIX_WIDTH: u16 = 17;
    const ADDR_PREFIX_WIDTH: u16 = 18;
    const VARS_PREFIX_WIDTH: u16 = 17;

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
        let label_cursor = initial_label.chars().count();
        let start_address_input = format!("{:04X}", start_addr.0);
        let end_address_input = format!("{:04X}", end_addr.0);
        let start_address_cursor = start_address_input.chars().count();
        let end_address_cursor = end_address_input.chars().count();
        let vars_input = format_scope_vars(&initial_vars);
        let vars_cursor = vars_input.chars().count();
        Self {
            start_offset,
            label_input: initial_label.clone(),
            initial_label,
            initial_vars,
            start_address_input,
            end_address_input,
            vars_input,
            active_field: ScopeField::Label,
            error_message: None,
            label_cursor,
            start_address_cursor,
            end_address_cursor,
            vars_cursor,
            label_scroll: Cell::new(0),
            vars_scroll: Cell::new(0),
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

    fn active_text_field_mut(&mut self) -> Option<(&mut String, &mut usize)> {
        match self.active_field {
            ScopeField::Label => Some((&mut self.label_input, &mut self.label_cursor)),
            ScopeField::StartAddress => Some((
                &mut self.start_address_input,
                &mut self.start_address_cursor,
            )),
            ScopeField::EndAddress => {
                Some((&mut self.end_address_input, &mut self.end_address_cursor))
            }
            ScopeField::Variables => Some((&mut self.vars_input, &mut self.vars_cursor)),
            _ => None,
        }
    }

    fn move_cursor_left(&mut self) {
        if let Some((buf, cursor)) = self.active_text_field_mut() {
            let clamped = (*cursor).min(buf.chars().count());
            *cursor = clamped.saturating_sub(1);
        }
    }

    fn move_cursor_right(&mut self) {
        if let Some((buf, cursor)) = self.active_text_field_mut() {
            let char_len = buf.chars().count();
            *cursor = (*cursor).min(char_len).saturating_add(1).min(char_len);
        }
    }

    fn move_cursor_home(&mut self) {
        if let Some((_, cursor)) = self.active_text_field_mut() {
            *cursor = 0;
        }
    }

    fn move_cursor_end(&mut self) {
        if let Some((buf, cursor)) = self.active_text_field_mut() {
            *cursor = buf.chars().count();
        }
    }

    fn insert_char_at_cursor(&mut self, c: char) {
        let max_len = self.max_field_len();
        if let Some((buf, cursor)) = self.active_text_field_mut()
            && buf.len() + c.len_utf8() <= max_len
        {
            let char_len = buf.chars().count();
            let pos = (*cursor).min(char_len);
            let byte_idx = char_to_byte_index(buf, pos);
            buf.insert(byte_idx, c);
            *cursor = pos + 1;
            self.error_message = None;
        }
    }

    fn backspace_at_cursor(&mut self) {
        if let Some((buf, cursor)) = self.active_text_field_mut() {
            let pos = (*cursor).min(buf.chars().count());
            if pos > 0 {
                let remove_pos = pos - 1;
                let byte_idx = char_to_byte_index(buf, remove_pos);
                buf.remove(byte_idx);
                *cursor = remove_pos;
                self.error_message = None;
            }
        }
    }

    fn delete_at_cursor(&mut self) {
        if let Some((buf, cursor)) = self.active_text_field_mut() {
            let char_len = buf.chars().count();
            let pos = (*cursor).min(char_len);
            if pos < char_len {
                let byte_idx = char_to_byte_index(buf, pos);
                buf.remove(byte_idx);
                *cursor = pos;
                self.error_message = None;
            }
        }
    }

    fn clear_active_field(&mut self) {
        if let Some((buf, cursor)) = self.active_text_field_mut() {
            buf.clear();
            *cursor = 0;
            self.error_message = None;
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

    fn active_scope_offset_range(&self, app_state: &AppState) -> Option<(usize, usize)> {
        if let Ok(start_val) = widget::parse_hex_u16(&self.start_address_input, "Start Address")
            && let Ok(end_val) = widget::parse_hex_u16(&self.end_address_input, "End Address")
            && let Ok(start_off) =
                app_state.resolve_addr_in_same_space(self.start_offset, Addr(start_val))
            && let Ok(end_off) =
                app_state.resolve_addr_in_same_space(self.start_offset, Addr(end_val))
            && start_off <= end_off
        {
            return Some((start_off, end_off));
        }
        app_state
            .annotations
            .scopes()
            .get(&self.start_offset)
            .copied()
            .map(|end_off| (self.start_offset, end_off))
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
    fn render(&self, f: &mut Frame, area: Rect, app_state: &AppState, ui_state: &mut UIState) {
        let theme = &ui_state.theme;
        let block = widget::create_dialog_block(" Edit Routine (Scope) ", theme);
        let dialog_height = if self.error_message.is_some() { 11 } else { 10 };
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
                Constraint::Length(1),          // 0: Label
                Constraint::Length(1),          // 1: Start Address
                Constraint::Length(1),          // 2: End Address
                Constraint::Length(1),          // 3: ZP Vars
                Constraint::Length(1),          // 4: Persistent ZP Vars hint / detected ZP addrs
                Constraint::Length(1),          // 5: Spacer
                Constraint::Length(1),          // 6: Buttons
                Constraint::Length(error_rows), // 7: Footer / error
                Constraint::Min(0),
            ])
            .split(inner);

        self.label_area.set(layout[0]);
        self.start_area.set(layout[1]);
        self.end_area.set(layout[2]);
        self.vars_area.set(layout[3]);

        let mut cursor_target: Option<CursorTarget> = None;

        let max_label_cols = layout[0].width.saturating_sub(Self::LABEL_PREFIX_WIDTH + 1) as usize;
        let label_window = visible_text_window(
            &self.label_input,
            self.label_cursor,
            self.label_scroll.get(),
            max_label_cols,
        );
        self.label_scroll.set(label_window.scroll);
        let displayed_label =
            if self.label_input.is_empty() && self.active_field != ScopeField::Label {
                "<none>"
            } else {
                label_window.slice
            };
        f.render_widget(
            Paragraph::new(Line::from(vec![
                Span::raw("Label:           "),
                Span::styled(displayed_label, field_style(ScopeField::Label)),
            ])),
            layout[0],
        );
        if self.active_field == ScopeField::Label {
            let col = u16::try_from(label_window.cursor_col).unwrap_or(64);
            cursor_target = Some(CursorTarget {
                row_area: layout[0],
                col_offset: Self::LABEL_PREFIX_WIDTH.saturating_add(col),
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
            let col = u16::try_from(
                self.start_address_cursor
                    .min(self.start_address_input.chars().count()),
            )
            .unwrap_or(5);
            cursor_target = Some(CursorTarget {
                row_area: layout[1],
                col_offset: Self::ADDR_PREFIX_WIDTH.saturating_add(col),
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
            let col = u16::try_from(
                self.end_address_cursor
                    .min(self.end_address_input.chars().count()),
            )
            .unwrap_or(5);
            cursor_target = Some(CursorTarget {
                row_area: layout[2],
                col_offset: Self::ADDR_PREFIX_WIDTH.saturating_add(col),
            });
        }

        let max_vars_cols = layout[3].width.saturating_sub(Self::VARS_PREFIX_WIDTH + 1) as usize;
        let vars_window = visible_text_window(
            &self.vars_input,
            self.vars_cursor,
            self.vars_scroll.get(),
            max_vars_cols,
        );
        self.vars_scroll.set(vars_window.scroll);
        let displayed_vars =
            if self.vars_input.is_empty() && self.active_field != ScopeField::Variables {
                "<none> ($FB=src_ptr, $FD=dst_ptr)"
            } else {
                vars_window.slice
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
            let col = u16::try_from(vars_window.cursor_col).unwrap_or(256);
            cursor_target = Some(CursorTarget {
                row_area: layout[3],
                col_offset: Self::VARS_PREFIX_WIDTH.saturating_add(col),
            });
        }

        let used_zp = self
            .active_scope_offset_range(app_state)
            .map(|(start_off, end_off)| app_state.referenced_zp_addrs_in_range(start_off, end_off))
            .unwrap_or_default();
        let zp_hint = format_zp_vars_hint(&used_zp);
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                zp_hint,
                Style::default().fg(theme.comment),
            ))),
            layout[4],
        );

        self.render_buttons(f, layout[6], ui_state);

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
        f.render_widget(Paragraph::new(footer).wrap(Wrap { trim: true }), layout[7]);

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
                } else {
                    self.move_cursor_left();
                }
                WidgetResult::Handled
            }
            KeyCode::Right => {
                if matches!(
                    self.active_field,
                    ScopeField::Save | ScopeField::Delete | ScopeField::Cancel
                ) {
                    self.move_focus(1);
                } else {
                    self.move_cursor_right();
                }
                WidgetResult::Handled
            }
            KeyCode::Home => {
                self.move_cursor_home();
                WidgetResult::Handled
            }
            KeyCode::End => {
                self.move_cursor_end();
                WidgetResult::Handled
            }
            KeyCode::Char('a') if key.modifiers == KeyModifiers::CONTROL => {
                self.move_cursor_home();
                WidgetResult::Handled
            }
            KeyCode::Char('e') if key.modifiers == KeyModifiers::CONTROL => {
                self.move_cursor_end();
                WidgetResult::Handled
            }
            KeyCode::Char(' ') => match self.active_field {
                ScopeField::Variables => {
                    self.insert_char_at_cursor(' ');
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
                self.clear_active_field();
                WidgetResult::Handled
            }
            KeyCode::Backspace => {
                self.backspace_at_cursor();
                WidgetResult::Handled
            }
            KeyCode::Delete => {
                self.delete_at_cursor();
                WidgetResult::Handled
            }
            KeyCode::Char(c)
                if key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT =>
            {
                if self.accepts_char(c) {
                    self.insert_char_at_cursor(c);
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
        let label_area = self.label_area.get();
        let start_area = self.start_area.get();
        let end_area = self.end_area.get();
        let vars_area = self.vars_area.get();
        if widget::rect_contains(label_area, mouse.column, mouse.row) {
            self.active_field = ScopeField::Label;
            let text_start = label_area.x.saturating_add(Self::LABEL_PREFIX_WIDTH);
            if mouse.column >= text_start {
                let rel_col = usize::from(mouse.column - text_start);
                self.label_cursor = self
                    .label_scroll
                    .get()
                    .saturating_add(rel_col)
                    .min(self.label_input.chars().count());
            }
        } else if widget::rect_contains(start_area, mouse.column, mouse.row) {
            self.active_field = ScopeField::StartAddress;
            let text_start = start_area.x.saturating_add(Self::ADDR_PREFIX_WIDTH);
            if mouse.column >= text_start {
                let rel_col = usize::from(mouse.column - text_start);
                self.start_address_cursor = rel_col.min(self.start_address_input.chars().count());
            }
        } else if widget::rect_contains(end_area, mouse.column, mouse.row) {
            self.active_field = ScopeField::EndAddress;
            let text_start = end_area.x.saturating_add(Self::ADDR_PREFIX_WIDTH);
            if mouse.column >= text_start {
                let rel_col = usize::from(mouse.column - text_start);
                self.end_address_cursor = rel_col.min(self.end_address_input.chars().count());
            }
        } else if widget::rect_contains(vars_area, mouse.column, mouse.row) {
            self.active_field = ScopeField::Variables;
            let text_start = vars_area.x.saturating_add(Self::VARS_PREFIX_WIDTH);
            if mouse.column >= text_start {
                let rel_col = usize::from(mouse.column - text_start);
                self.vars_cursor = self
                    .vars_scroll
                    .get()
                    .saturating_add(rel_col)
                    .min(self.vars_input.chars().count());
            }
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
            assert_eq!(area.height, 10, "ScopeDialog height must stay compact");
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

    #[test]
    fn test_scope_dialog_cursor_left_right_mid_edit_and_horizontal_scroll() {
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

        // Move focus to Variables ("$FB=src_ptr", cursor starts at 11).
        h.dialog.active_field = ScopeField::Variables;
        assert_eq!(h.dialog.vars_input, "$FB=src_ptr");

        // Left 4 moves cursor before "_ptr" (index 7); Backspace removes 'c', typing 'X' inserts mid-string.
        for _ in 0..4 {
            h.key(KeyCode::Left);
        }
        h.key(KeyCode::Backspace);
        h.key(KeyCode::Char('X'));
        assert_eq!(h.dialog.vars_input, "$FB=srX_ptr");

        // Right 1 + Delete removes 'p' at cursor.
        h.key(KeyCode::Right);
        h.key(KeyCode::Delete);
        assert_eq!(h.dialog.vars_input, "$FB=srX_tr");

        // Home + Right 1 + Delete + 'A' edits the hex address at the start of the field.
        h.key(KeyCode::Home);
        h.key(KeyCode::Right);
        h.key(KeyCode::Delete);
        h.key(KeyCode::Char('A'));
        assert_eq!(h.dialog.vars_input, "$AB=srX_tr");

        // End + space + second alias appends cleanly at the end.
        h.key(KeyCode::End);
        h.type_str(", $FD=dst_ptr");
        assert_eq!(h.dialog.vars_input, "$AB=srX_tr, $FD=dst_ptr");

        // Cursor movement also works in Label, StartAddress, and EndAddress.
        h.dialog.active_field = ScopeField::Label;
        h.key_mod(KeyCode::Char('a'), KeyModifiers::CONTROL);
        h.type_str("my_");
        assert_eq!(h.dialog.label_input, "my_init_irq");
        h.key_mod(KeyCode::Char('e'), KeyModifiers::CONTROL);
        h.type_str("_v2");
        assert_eq!(h.dialog.label_input, "my_init_irq_v2");

        // Horizontal scroll keeps cursor visible when ZP Vars exceeds viewport width.
        h.dialog.active_field = ScopeField::Variables;
        h.dialog.vars_input =
            "$FB=source_pointer_lo, $FC=source_pointer_hi, $FD=dest_pointer_lo".to_string();
        h.key(KeyCode::End);
        terminal
            .draw(|f| h.dialog.render(f, f.area(), &h.app_state, &mut h.ui_state))
            .expect("draw long vars at end");
        let vars_area = h.dialog.vars_area.get();
        let end_cursor = terminal
            .get_cursor_position()
            .expect("cursor at end of long vars");
        assert_eq!(end_cursor.y, vars_area.y);
        assert!(
            end_cursor.x < vars_area.right(),
            "cursor must stay inside vars_area right edge: {end_cursor:?} vs {vars_area:?}"
        );
        assert!(
            h.dialog.vars_scroll.get() > 0,
            "long vars input must scroll horizontally when cursor is at end"
        );

        // Jumping Home resets scroll to 0 and places cursor right after "ZP Vars:         ".
        h.key(KeyCode::Home);
        terminal
            .draw(|f| h.dialog.render(f, f.area(), &h.app_state, &mut h.ui_state))
            .expect("draw long vars at home");
        assert_eq!(h.dialog.vars_scroll.get(), 0);
        let home_cursor = terminal
            .get_cursor_position()
            .expect("cursor at home of long vars");
        assert_eq!(
            home_cursor,
            Position::new(vars_area.x + ScopeDialog::VARS_PREFIX_WIDTH, vars_area.y)
        );

        // Mouse click at column offset 4 inside the ZP Vars text moves cursor to index 4.
        let click_col = vars_area.x + ScopeDialog::VARS_PREFIX_WIDTH + 4;
        h.mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: click_col,
            row: vars_area.y,
            modifiers: KeyModifiers::NONE,
        });
        assert_eq!(h.dialog.vars_cursor, 4);
    }

    #[test]
    fn test_scope_dialog_zp_hint_shows_two_var_syntax_and_detected_zp_addrs() {
        assert_eq!(
            format_zp_vars_hint(&[]),
            "  Format: $FB=src_ptr, $FD=dst_ptr (comma-separated)"
        );
        assert_eq!(
            format_zp_vars_hint(&[Addr(0x0020)]),
            "  Used ZP: $20  (e.g. $20=a, $FD=b)"
        );
        assert_eq!(
            format_zp_vars_hint(&[Addr(0x00FD)]),
            "  Used ZP: $FD  (e.g. $FD=a, $FE=b)"
        );
        assert_eq!(
            format_zp_vars_hint(&[Addr(0x00FB), Addr(0x00FD)]),
            "  Used ZP: $FB, $FD  (e.g. $FB=a, $FD=b)"
        );
        assert_eq!(
            format_zp_vars_hint(&[
                Addr(0x0002),
                Addr(0x0003),
                Addr(0x0010),
                Addr(0x0011),
                Addr(0x0020),
                Addr(0x00FB),
                Addr(0x00FD),
            ]),
            "  Used ZP: $02, $03, $10, $11, $20 +2  (e.g. $02=a, $03=b)"
        );

        // Render ScopeDialog over a routine that uses `LDA ($FB),Y; STA ($FD),Y; RTS`
        // and verify the persistent hint stays visible even while ZP Vars is focused.
        let mut app_state = AppState::new();
        let code = vec![
            0xB1, 0xFB, // LDA ($FB),Y
            0x91, 0xFD, // STA ($FD),Y
            0x60, // RTS
        ];
        app_state
            .load_binary(Addr(0x0800), code)
            .expect("load fixture");
        app_state.block_types = vec![BlockType::Code; 5];

        let mut h = DialogHarness::new(
            ScopeDialog::new(0, Addr(0x0800), Addr(0x0804), "copy_byte", BTreeMap::new()),
            app_state,
        );

        // Unfocused placeholder shows two comma-separated variables.
        let unfocused = render_widget_text(&h.dialog, &h.app_state, &mut h.ui_state);
        assert!(
            unfocused.contains("<none> ($FB=src_ptr, $FD=dst_ptr)"),
            "unfocused placeholder must show two comma-separated variables:\n{unfocused}"
        );
        assert!(
            unfocused.contains("Used ZP: $FB, $FD  (e.g. $FB=a, $FD=b)"),
            "expected detected ZP hint:\n{unfocused}"
        );

        // Focusing ZP Vars still keeps the detected ZP + comma syntax hint visible.
        h.dialog.active_field = ScopeField::Variables;
        let focused = render_widget_text(&h.dialog, &h.app_state, &mut h.ui_state);
        assert!(
            focused.contains("Used ZP: $FB, $FD  (e.g. $FB=a, $FD=b)"),
            "hint must stay visible while ZP Vars is focused:\n{focused}"
        );
    }
}
