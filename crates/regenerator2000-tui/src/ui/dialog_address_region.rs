//! Modal dialog (`Shift+R`) for creating, editing, or deleting an [`AddressRegion`].

use crate::ui::widget::{self, CursorTarget, DialogButton, Widget, WidgetResult};
use crate::ui_state::{AppAction, UIState};
use crate::utils;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph, Wrap};
use regenerator2000_core::state::{Addr, AddressRegion, AppState, RegionId, RegionKind};

/// Unified isolation state shown by [`AddressRegionDialog`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegionIsolation {
    /// Neither inward nor outward isolation is active.
    Off,
    /// Both inward and outward isolation are active (`disallow_inward = true, disallow_outward = true`).
    On,
    /// Asymmetric `.dis65` or MCP isolation flags preserved unless toggled by the user.
    Partial {
        /// Preserved `disallow_inward` flag.
        inward: bool,
        /// Preserved `disallow_outward` flag.
        outward: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct IsolationFlags {
    disallow_inward: bool,
    disallow_outward: bool,
}

impl RegionIsolation {
    #[must_use]
    const fn from_flags(disallow_inward: bool, disallow_outward: bool) -> Self {
        match (disallow_inward, disallow_outward) {
            (false, false) => Self::Off,
            (true, true) => Self::On,
            (inward, outward) => Self::Partial { inward, outward },
        }
    }

    #[must_use]
    const fn to_flags(self) -> IsolationFlags {
        match self {
            Self::Off => IsolationFlags {
                disallow_inward: false,
                disallow_outward: false,
            },
            Self::On => IsolationFlags {
                disallow_inward: true,
                disallow_outward: true,
            },
            Self::Partial { inward, outward } => IsolationFlags {
                disallow_inward: inward,
                disallow_outward: outward,
            },
        }
    }

    #[must_use]
    const fn toggled(self) -> Self {
        match self {
            Self::Off | Self::Partial { .. } => Self::On,
            Self::On => Self::Off,
        }
    }

    #[must_use]
    const fn label(self) -> &'static str {
        match self {
            Self::Off => "[ ] Isolate (e.g. 1541 drive code)",
            Self::On => "[X] Isolate (e.g. 1541 drive code)",
            Self::Partial { .. } => "[~] Isolate (partial; Space to enable)",
        }
    }
}

/// Interactive fields and buttons in [`AddressRegionDialog`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddressRegionField {
    /// 16-bit hexadecimal runtime origin (omitted for `NonAddressable` regions).
    RuntimeOrigin,
    /// Inclusive 16-bit hexadecimal start address (shown when editing an existing region).
    StartAddress,
    /// Inclusive 16-bit hexadecimal end address (shown when editing an existing region).
    EndAddress,
    /// Optional human-readable region name.
    Name,
    /// Unified isolation toggle setting both `disallow_inward` and `disallow_outward`.
    Isolate,
    /// Primary confirmation button (`< Add >` or `< Save >`).
    Confirm,
    /// Region deletion button (`< Delete Region >`), shown when editing an existing region.
    Delete,
    /// Cancel button (`< Cancel >`).
    Cancel,
}

/// Simplified modal dialog for creating, updating, or deleting an [`AddressRegion`].
pub struct AddressRegionDialog {
    /// Original region when editing (`None` when creating a new region).
    pub existing: Option<AddressRegion>,
    /// Inclusive file start offset selected when opening Add mode.
    add_file_start: usize,
    /// Exclusive file end offset selected when opening Add mode.
    add_file_end: usize,
    /// Hexadecimal 16-bit runtime origin input (empty for `NonAddressable` regions).
    pub runtime_origin_input: String,
    /// Inclusive hexadecimal 16-bit start address input (editable in Edit mode).
    pub start_address_input: String,
    /// Inclusive hexadecimal 16-bit end address input (editable in Edit mode).
    pub end_address_input: String,
    /// Optional display name input.
    pub name_input: String,
    /// Simplified isolation state (preserving untouched asymmetric flags).
    pub isolation: RegionIsolation,
    /// Currently focused form field or button.
    pub active_field: AddressRegionField,
    /// Inline validation error shown when submission fails.
    pub error_message: Option<String>,
}

impl AddressRegionDialog {
    /// Creates an [`AddressRegionDialog`] pre-populated from `existing` when editing, or from
    /// `[file_start, file_end)` relative to `base_origin` when adding a new region.
    #[must_use]
    pub fn new(
        existing: Option<AddressRegion>,
        file_start: usize,
        file_end: usize,
        base_origin: Addr,
    ) -> Self {
        match existing {
            Some(region) => {
                let (runtime_origin_input, active_field) = match region.kind {
                    RegionKind::Relocated { runtime_origin } => (
                        format!("{:04X}", runtime_origin.0),
                        AddressRegionField::RuntimeOrigin,
                    ),
                    RegionKind::NonAddressable => (String::new(), AddressRegionField::StartAddress),
                };
                let storage_exceeds_u16 = usize::from(base_origin.0) + region.file_end > 0x10000;
                let (start_address_input, end_address_input) = if storage_exceeds_u16 {
                    (
                        format!("+${:04X}", region.file_start),
                        format!("+${:04X}", region.file_end.saturating_sub(1)),
                    )
                } else {
                    let start_addr = base_origin.0 + region.file_start as u16;
                    let end_addr = base_origin.0 + region.file_end.saturating_sub(1) as u16;
                    (format!("{start_addr:04X}"), format!("{end_addr:04X}"))
                };
                let isolation =
                    RegionIsolation::from_flags(region.disallow_inward, region.disallow_outward);
                Self {
                    add_file_start: region.file_start,
                    add_file_end: region.file_end,
                    runtime_origin_input,
                    start_address_input,
                    end_address_input,
                    name_input: region.name.clone().unwrap_or_default(),
                    isolation,
                    existing: Some(region),
                    active_field,
                    error_message: None,
                }
            }
            None => Self {
                existing: None,
                add_file_start: file_start,
                add_file_end: file_end,
                runtime_origin_input: String::new(),
                start_address_input: String::new(),
                end_address_input: String::new(),
                name_input: String::new(),
                isolation: RegionIsolation::Off,
                active_field: AddressRegionField::RuntimeOrigin,
                error_message: None,
            },
        }
    }

    #[must_use]
    fn is_non_addressable(&self) -> bool {
        self.existing
            .as_ref()
            .is_some_and(|r| r.kind == RegionKind::NonAddressable)
    }

    #[must_use]
    fn visible_fields(&self) -> Vec<AddressRegionField> {
        let mut fields = Vec::with_capacity(8);
        if !self.is_non_addressable() {
            fields.push(AddressRegionField::RuntimeOrigin);
        }
        if self.existing.is_some() {
            fields.push(AddressRegionField::StartAddress);
            fields.push(AddressRegionField::EndAddress);
        }
        fields.push(AddressRegionField::Name);
        fields.push(AddressRegionField::Isolate);
        fields.push(AddressRegionField::Confirm);
        if self.existing.is_some() {
            fields.push(AddressRegionField::Delete);
        }
        fields.push(AddressRegionField::Cancel);
        fields
    }

    fn move_focus(&mut self, delta: isize) {
        let fields = self.visible_fields();
        self.active_field = widget::step_focus(&fields, self.active_field, delta);
    }

    fn parse_bound_offset(raw: &str, field_name: &str, base_origin: Addr) -> Result<usize, String> {
        let trimmed = raw.trim();
        if let Some(rest) = trimmed.strip_prefix('+') {
            let hex = widget::strip_hex_prefix(rest);
            if hex.is_empty() {
                return Err(format!(
                    "{field_name} cannot be empty (expected +$XXXX or 4-digit hex)"
                ));
            }
            return usize::from_str_radix(hex, 16).map_err(|_| {
                format!("Invalid {field_name} '{raw}' (expected +$XXXX or 16-bit hex)")
            });
        }
        let addr = Addr(widget::parse_hex_u16(raw, field_name)?);
        if addr < base_origin {
            return Err(format!(
                "{field_name} ${:04X} is before binary origin ${:04X}",
                addr.0, base_origin.0
            ));
        }
        Ok(usize::from(addr.0 - base_origin.0))
    }

    fn build_candidate(&self, id: RegionId, app_state: &AppState) -> Result<AddressRegion, String> {
        let (file_start, file_end) = if self.existing.is_some() {
            let base_origin = app_state.origin();
            let start_off =
                Self::parse_bound_offset(&self.start_address_input, "Start Address", base_origin)?;
            let end_off =
                Self::parse_bound_offset(&self.end_address_input, "End Address", base_origin)?;
            if end_off < start_off {
                return Err("End Address must be >= Start Address".to_string());
            }
            (start_off, end_off + 1)
        } else {
            (self.add_file_start, self.add_file_end)
        };
        let kind = if self.is_non_addressable() {
            RegionKind::NonAddressable
        } else {
            let origin = widget::parse_hex_u16(&self.runtime_origin_input, "Runtime Origin")?;
            RegionKind::Relocated {
                runtime_origin: Addr(origin),
            }
        };
        let name = {
            let trimmed = self.name_input.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        };
        // Preserve `pre_label` (edited via `l` on the region header) and untouched
        // asymmetric isolation flags on existing regions.
        let pre_label = self.existing.as_ref().and_then(|r| r.pre_label.clone());
        let IsolationFlags {
            disallow_inward,
            disallow_outward,
        } = self.isolation.to_flags();

        Ok(AddressRegion {
            id,
            file_start,
            file_end,
            kind,
            name,
            pre_label,
            disallow_inward,
            disallow_outward,
        })
    }

    fn try_submit(&mut self, app_state: &AppState, ui_state: &mut UIState) -> WidgetResult {
        let is_edit = self.existing.is_some();
        let id = self
            .existing
            .as_ref()
            .map_or_else(|| app_state.address_map.next_region_id(), |r| r.id);

        let region = match self.build_candidate(id, app_state) {
            Ok(region) => region,
            Err(err) => {
                self.error_message = Some(err.clone());
                ui_state.set_status_message(err);
                return WidgetResult::Handled;
            }
        };

        // Delegate full domain validation (bounds, wraparound, overlaps, pre-label uniqueness,
        // and isolation migration conflicts) directly to `AppState`.
        let validation = if is_edit {
            app_state.create_update_region_command(region.clone())
        } else {
            app_state.create_add_region_command(region.clone())
        };
        if let Err(err) = validation {
            let msg = err.to_string();
            self.error_message = Some(msg.clone());
            ui_state.set_status_message(msg);
            return WidgetResult::Handled;
        }

        self.error_message = None;
        if is_edit {
            WidgetResult::Action(AppAction::UpdateAddressRegion(region))
        } else {
            WidgetResult::Action(AppAction::AddAddressRegion(region))
        }
    }

    fn active_text_buffer_mut(&mut self) -> Option<&mut String> {
        match self.active_field {
            AddressRegionField::RuntimeOrigin if !self.is_non_addressable() => {
                Some(&mut self.runtime_origin_input)
            }
            AddressRegionField::StartAddress => Some(&mut self.start_address_input),
            AddressRegionField::EndAddress => Some(&mut self.end_address_input),
            AddressRegionField::Name => Some(&mut self.name_input),
            _ => None,
        }
    }

    #[must_use]
    fn accepts_char(&self, ch: char) -> bool {
        match self.active_field {
            AddressRegionField::RuntimeOrigin => ch.is_ascii_hexdigit() || ch == '$',
            AddressRegionField::StartAddress | AddressRegionField::EndAddress => {
                ch.is_ascii_hexdigit() || ch == '$' || ch == '+'
            }
            AddressRegionField::Name => !ch.is_control(),
            _ => false,
        }
    }

    #[must_use]
    fn max_field_len(&self) -> usize {
        match self.active_field {
            AddressRegionField::RuntimeOrigin => 5,
            AddressRegionField::StartAddress | AddressRegionField::EndAddress => 8,
            AddressRegionField::Name => 64,
            _ => 0,
        }
    }

    #[must_use]
    fn format_add_range(&self, app_state: &AppState) -> String {
        if self.add_file_end <= self.add_file_start {
            return format!(
                "+${:04X}..+${:04X} (0 bytes)",
                self.add_file_start, self.add_file_end
            );
        }
        let len = self.add_file_end - self.add_file_start;
        let phys_start = app_state.address_map.physical_addr(self.add_file_start);
        let phys_end = app_state.address_map.physical_addr(self.add_file_end - 1);
        if len == 1 {
            format!("${:04X} (1 byte)", phys_start.0)
        } else {
            format!("${:04X}-${:04X} ({len} bytes)", phys_start.0, phys_end.0)
        }
    }

    fn render_buttons(&self, f: &mut Frame, area: Rect, ui_state: &UIState) {
        let theme = &ui_state.theme;
        let confirm_text = if self.existing.is_some() {
            " < Save > "
        } else {
            " < Add > "
        };
        let mut buttons = vec![DialogButton {
            label: confirm_text,
            active: self.active_field == AddressRegionField::Confirm,
            focused_fg: theme.highlight_fg,
            unfocused_fg: theme.dialog_fg,
        }];
        if self.existing.is_some() {
            buttons.push(DialogButton {
                label: " < Delete Region > ",
                active: self.active_field == AddressRegionField::Delete,
                focused_fg: theme.error_fg,
                unfocused_fg: theme.error_fg,
            });
        }
        buttons.push(DialogButton {
            label: " < Cancel > ",
            active: self.active_field == AddressRegionField::Cancel,
            focused_fg: theme.highlight_fg,
            unfocused_fg: theme.dialog_fg,
        });
        widget::render_dialog_buttons(f, area, ui_state, &buttons);
    }
}

impl Widget for AddressRegionDialog {
    fn render(&self, f: &mut Frame, area: Rect, app_state: &AppState, ui_state: &mut UIState) {
        let theme = &ui_state.theme;
        let is_edit = self.existing.is_some();
        let title = match self.existing.as_ref() {
            Some(region) if region.kind == RegionKind::NonAddressable => {
                format!(" Edit Non-Addressable Region (R{}) ", region.id.0)
            }
            Some(region) => format!(" Edit Relocated Region (R{}) ", region.id.0),
            None => " Relocate Block (Pseudo-PC) ".to_string(),
        };
        let block = widget::create_dialog_block(&title, theme);
        let dialog_height = match (is_edit, self.error_message.is_some()) {
            (false, false) => 10,
            (false, true) | (true, false) => 11,
            (true, true) => 12,
        };
        let area = utils::centered_rect_adaptive(60, 68, 0, dialog_height, area);
        ui_state.active_dialog_area = area;

        let inner = block.inner(area);
        f.render_widget(Clear, area);
        f.render_widget(block, area);

        let field_style = |field: AddressRegionField| {
            if self.active_field == field {
                Style::default()
                    .fg(theme.highlight_fg)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.dialog_fg)
            }
        };

        let mut constraints = Vec::with_capacity(9);
        constraints.push(Constraint::Length(1)); // Row 0: Runtime Origin (or Mode in NA edit)
        if is_edit {
            constraints.push(Constraint::Length(1)); // Start Address
            constraints.push(Constraint::Length(1)); // End Address
        } else {
            constraints.push(Constraint::Length(1)); // Read-only Range
        }
        constraints.push(Constraint::Length(1)); // Name
        constraints.push(Constraint::Length(1)); // Isolate
        constraints.push(Constraint::Length(1)); // Spacer
        constraints.push(Constraint::Length(1)); // Buttons
        constraints.push(Constraint::Length(if self.error_message.is_some() {
            2
        } else {
            1
        })); // Error / hint
        constraints.push(Constraint::Min(0));

        let layout = Layout::default()
            .direction(Direction::Vertical)
            .constraints(constraints)
            .split(inner);

        let mut row = 0usize;
        let mut cursor_target: Option<CursorTarget> = None;

        if self.is_non_addressable() {
            f.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled("Mode:            ", Style::default().fg(theme.comment)),
                    Span::styled("Non-Addressable", Style::default().fg(theme.comment)),
                ])),
                layout[row],
            );
        } else {
            f.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::raw("Runtime Origin:  $"),
                    Span::styled(
                        format!("{:<6}", self.runtime_origin_input),
                        field_style(AddressRegionField::RuntimeOrigin),
                    ),
                    Span::styled(" (4-digit hex)", Style::default().fg(theme.comment)),
                ])),
                layout[row],
            );
            if self.active_field == AddressRegionField::RuntimeOrigin {
                let len = u16::try_from(self.runtime_origin_input.chars().count()).unwrap_or(5);
                cursor_target = Some(CursorTarget {
                    row_area: layout[row],
                    col_offset: 18u16.saturating_add(len),
                });
            }
        }
        row += 1;

        if is_edit {
            let base_origin = app_state.origin();
            let parsed_start =
                Self::parse_bound_offset(&self.start_address_input, "Start Address", base_origin)
                    .ok();
            let parsed_end =
                Self::parse_bound_offset(&self.end_address_input, "End Address", base_origin).ok();
            let start_is_file_off = self.start_address_input.trim().starts_with('+');
            let end_is_file_off = self.end_address_input.trim().starts_with('+');

            let start_prefix = if start_is_file_off {
                "Start Address:   "
            } else {
                "Start Address:   $"
            };
            let start_hint = if start_is_file_off {
                " (file offset, inclusive)".to_string()
            } else if let Some(off) = parsed_start {
                format!(" (+${off:04X}, inclusive)")
            } else {
                " (inclusive)".to_string()
            };
            f.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::raw(start_prefix),
                    Span::styled(
                        format!("{:<6}", self.start_address_input),
                        field_style(AddressRegionField::StartAddress),
                    ),
                    Span::styled(start_hint, Style::default().fg(theme.comment)),
                ])),
                layout[row],
            );
            if self.active_field == AddressRegionField::StartAddress {
                let len = u16::try_from(self.start_address_input.chars().count()).unwrap_or(8);
                let col_base = u16::try_from(start_prefix.len()).unwrap_or(18);
                cursor_target = Some(CursorTarget {
                    row_area: layout[row],
                    col_offset: col_base.saturating_add(len),
                });
            }
            row += 1;

            let end_prefix = if end_is_file_off {
                "End Address:     "
            } else {
                "End Address:     $"
            };
            let end_hint = match (parsed_start, parsed_end) {
                (Some(start), Some(end)) if end >= start => {
                    let count = (end - start) + 1;
                    let noun = if count == 1 { "byte" } else { "bytes" };
                    format!(" ({count} {noun}, inclusive)")
                }
                _ => " (inclusive)".to_string(),
            };
            f.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::raw(end_prefix),
                    Span::styled(
                        format!("{:<6}", self.end_address_input),
                        field_style(AddressRegionField::EndAddress),
                    ),
                    Span::styled(end_hint, Style::default().fg(theme.comment)),
                ])),
                layout[row],
            );
            if self.active_field == AddressRegionField::EndAddress {
                let len = u16::try_from(self.end_address_input.chars().count()).unwrap_or(8);
                let col_base = u16::try_from(end_prefix.len()).unwrap_or(18);
                cursor_target = Some(CursorTarget {
                    row_area: layout[row],
                    col_offset: col_base.saturating_add(len),
                });
            }
            row += 1;
        } else {
            let range_text = self.format_add_range(app_state);
            f.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::raw("Range:           "),
                    Span::styled(range_text, Style::default().fg(theme.comment)),
                ])),
                layout[row],
            );
            row += 1;
        }

        let displayed_name =
            if self.name_input.is_empty() && self.active_field != AddressRegionField::Name {
                "<none>"
            } else {
                self.name_input.as_str()
            };
        f.render_widget(
            Paragraph::new(Line::from(vec![
                Span::raw("Name (optional): "),
                Span::styled(displayed_name, field_style(AddressRegionField::Name)),
            ])),
            layout[row],
        );
        if self.active_field == AddressRegionField::Name {
            let len = u16::try_from(self.name_input.chars().count()).unwrap_or(64);
            cursor_target = Some(CursorTarget {
                row_area: layout[row],
                col_offset: 17u16.saturating_add(len),
            });
        }
        row += 1;

        f.render_widget(
            Paragraph::new(Line::from(vec![Span::styled(
                self.isolation.label(),
                field_style(AddressRegionField::Isolate),
            )])),
            layout[row],
        );
        row += 2; // Skip spacer row.

        self.render_buttons(f, layout[row], ui_state);
        row += 1;

        let footer = if let Some(ref err) = self.error_message {
            Line::from(Span::styled(
                err.as_str(),
                Style::default().fg(theme.error_fg),
            ))
        } else {
            Line::from(Span::styled(
                "Tab/Arrows: Navigate | Space: Toggle | Enter: Apply | Esc: Cancel",
                Style::default().fg(theme.comment),
            ))
        };
        f.render_widget(
            Paragraph::new(footer).wrap(Wrap { trim: true }),
            layout[row],
        );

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
                    AddressRegionField::Confirm
                        | AddressRegionField::Delete
                        | AddressRegionField::Cancel
                ) {
                    self.move_focus(-1);
                }
                WidgetResult::Handled
            }
            KeyCode::Right => {
                if matches!(
                    self.active_field,
                    AddressRegionField::Confirm
                        | AddressRegionField::Delete
                        | AddressRegionField::Cancel
                ) {
                    self.move_focus(1);
                }
                WidgetResult::Handled
            }
            KeyCode::Char(' ') => match self.active_field {
                AddressRegionField::Isolate => {
                    self.isolation = self.isolation.toggled();
                    self.error_message = None;
                    WidgetResult::Handled
                }
                AddressRegionField::Name => {
                    if self.name_input.len() < self.max_field_len() {
                        self.name_input.push(' ');
                        self.error_message = None;
                    }
                    WidgetResult::Handled
                }
                AddressRegionField::Confirm => self.try_submit(app_state, ui_state),
                AddressRegionField::Delete => {
                    if let Some(ref existing) = self.existing {
                        WidgetResult::Action(AppAction::RemoveAddressRegion(existing.id))
                    } else {
                        WidgetResult::Handled
                    }
                }
                AddressRegionField::Cancel => {
                    ui_state.set_status_message("Ready");
                    WidgetResult::Close
                }
                _ => WidgetResult::Handled,
            },
            KeyCode::Enter => match self.active_field {
                AddressRegionField::Cancel => {
                    ui_state.set_status_message("Ready");
                    WidgetResult::Close
                }
                AddressRegionField::Delete => {
                    if let Some(ref existing) = self.existing {
                        WidgetResult::Action(AppAction::RemoveAddressRegion(existing.id))
                    } else {
                        WidgetResult::Handled
                    }
                }
                _ => self.try_submit(app_state, ui_state),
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::scoped_input::test_support::{DialogHarness, render_widget_text};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Cell;
    use ratatui::layout::Position;
    use regenerator2000_core::state::BlockType;

    #[test]
    fn test_address_region_dialog_add_mode_minimal_validation_and_isolate() {
        let mut app_state = AppState::new();
        app_state.set_origin(Addr(0x0801));
        app_state.raw_data = vec![0xEA; 0x20];
        app_state.block_types = vec![BlockType::Code; 0x20];

        let mut h = DialogHarness::new(
            AddressRegionDialog::new(None, 0x08, 0x18, Addr(0x0801)),
            app_state,
        );
        assert_eq!(h.dialog.active_field, AddressRegionField::RuntimeOrigin);

        let initial = render_widget_text(&h.dialog, &h.app_state, &mut h.ui_state);
        let runtime_pos = initial
            .find("Runtime Origin:")
            .expect("Add dialog must show Runtime Origin");
        let range_pos = initial
            .find("Range:")
            .expect("Add dialog must show read-only Range");
        assert!(
            runtime_pos < range_pos,
            "Runtime Origin must appear before Range:\n{initial}"
        );
        assert!(
            initial.contains("$0809-$0818 (16 bytes)"),
            "Add dialog should format physical range and length:\n{initial}"
        );
        assert!(
            initial.contains("[ ] Isolate (e.g. 1541 drive code)"),
            "Add dialog should show unchecked Isolate toggle:\n{initial}"
        );
        assert!(
            !initial.contains("Mode:"),
            "Add dialog must hide Mode selector:\n{initial}"
        );
        assert!(
            !initial.contains("Pre-Label:"),
            "Add dialog must hide Pre-Label:\n{initial}"
        );
        assert!(
            !initial.contains("Disallow Inward"),
            "Add dialog must hide separate Disallow Inward:\n{initial}"
        );

        // 1. Invalid hex runtime origin keeps dialog open with inline error.
        h.type_str("$ZZZZ");
        assert_eq!(h.key(KeyCode::Enter), WidgetResult::Handled);
        assert!(
            h.dialog
                .error_message
                .as_deref()
                .is_some_and(|e| e.contains("Runtime Origin")),
            "expected invalid runtime origin error: {:?}",
            h.dialog.error_message
        );

        // 2. Runtime wraparound (`0xFFF8 + 0x10 > 0x10000`) rejected without panicking.
        h.dialog.runtime_origin_input = "FFF8".to_string();
        assert_eq!(h.key(KeyCode::Enter), WidgetResult::Handled);
        assert!(
            h.dialog
                .error_message
                .as_deref()
                .is_some_and(|e| !e.is_empty()),
            "expected wraparound error"
        );

        // 3. Valid origin + name + Isolate sets both disallow flags cleanly.
        h.dialog.runtime_origin_input = "0334".to_string();
        h.dialog.name_input = "drive_stub".to_string();
        h.dialog.active_field = AddressRegionField::Isolate;
        h.key(KeyCode::Char(' '));
        assert_eq!(h.dialog.isolation, RegionIsolation::On);

        assert_eq!(
            h.key(KeyCode::Enter),
            WidgetResult::Action(AppAction::AddAddressRegion(AddressRegion {
                id: RegionId(1),
                file_start: 0x08,
                file_end: 0x18,
                kind: RegionKind::Relocated {
                    runtime_origin: Addr(0x0334),
                },
                name: Some("drive_stub".to_string()),
                pre_label: None,
                disallow_inward: true,
                disallow_outward: true,
            }))
        );
    }

    #[test]
    fn test_address_region_dialog_edit_addresses_partial_isolation_and_delete() {
        let mut app_state = AppState::new();
        app_state.set_origin(Addr(0x0800));
        app_state.raw_data = vec![0xEA; 0x30];
        app_state.block_types = vec![BlockType::Code; 0x30];

        let region = AddressRegion {
            id: RegionId(2),
            file_start: 0x10,
            file_end: 0x20,
            kind: RegionKind::Relocated {
                runtime_origin: Addr(0x0334),
            },
            name: Some("stub".to_string()),
            pre_label: Some("stub_src".to_string()),
            disallow_inward: true,
            disallow_outward: false,
        };
        app_state
            .create_add_region_command(region.clone())
            .expect("add R2")
            .apply(&mut app_state);

        let mut h = DialogHarness::new(
            AddressRegionDialog::new(Some(region), 0x10, 0x20, Addr(0x0800)),
            app_state,
        );
        assert_eq!(h.dialog.runtime_origin_input, "0334");
        assert_eq!(h.dialog.start_address_input, "0810");
        assert_eq!(h.dialog.end_address_input, "081F");
        assert_eq!(h.dialog.name_input, "stub");
        assert_eq!(
            h.dialog.isolation,
            RegionIsolation::Partial {
                inward: true,
                outward: false,
            }
        );

        let rendered = render_widget_text(&h.dialog, &h.app_state, &mut h.ui_state);
        assert!(
            rendered.contains("Edit Relocated Region (R2)"),
            "Edit dialog title missing:\n{rendered}"
        );
        let runtime_pos = rendered
            .find("Runtime Origin:")
            .expect("Edit dialog missing Runtime Origin");
        let start_pos = rendered
            .find("Start Address:   $0810")
            .expect("Edit dialog missing Start Address");
        let end_pos = rendered
            .find("End Address:     $081F")
            .expect("Edit dialog missing End Address");
        assert!(
            runtime_pos < start_pos && start_pos < end_pos,
            "Runtime Origin must appear before Start/End Address:\n{rendered}"
        );
        assert!(
            rendered.contains("(+$0010, inclusive)"),
            "Edit dialog missing physical offset hint:\n{rendered}"
        );
        assert!(
            rendered.contains("(16 bytes, inclusive)"),
            "Edit dialog missing inclusive byte count hint:\n{rendered}"
        );
        assert!(
            rendered.contains("[~] Isolate (partial; Space to enable)"),
            "Edit dialog should indicate partial isolation:\n{rendered}"
        );
        assert!(
            rendered.contains("< Delete Region >"),
            "Edit dialog missing Delete button:\n{rendered}"
        );

        // Saving without toggling Isolate preserves `pre_label` and asymmetric isolation flags.
        assert_eq!(
            h.key(KeyCode::Enter),
            WidgetResult::Action(AppAction::UpdateAddressRegion(AddressRegion {
                id: RegionId(2),
                file_start: 0x10,
                file_end: 0x20,
                kind: RegionKind::Relocated {
                    runtime_origin: Addr(0x0334),
                },
                name: Some("stub".to_string()),
                pre_label: Some("stub_src".to_string()),
                disallow_inward: true,
                disallow_outward: false,
            }))
        );

        // Editing inclusive Start/End Address validates bounds and converts back to [start, end).
        h.dialog.start_address_input = "07FF".to_string();
        assert_eq!(h.key(KeyCode::Enter), WidgetResult::Handled);
        assert!(
            h.dialog
                .error_message
                .as_deref()
                .is_some_and(|e| e.contains("before binary origin")),
            "expected pre-origin error: {:?}",
            h.dialog.error_message
        );
        h.dialog.start_address_input = "0812".to_string();
        h.dialog.end_address_input = "0811".to_string();
        assert_eq!(h.key(KeyCode::Enter), WidgetResult::Handled);
        assert!(
            h.dialog
                .error_message
                .as_deref()
                .is_some_and(|e| e.contains("must be >=")),
            "expected inverted address range error: {:?}",
            h.dialog.error_message
        );
        h.dialog.end_address_input = "0818".to_string();
        assert_eq!(
            h.key(KeyCode::Enter),
            WidgetResult::Action(AppAction::UpdateAddressRegion(AddressRegion {
                id: RegionId(2),
                file_start: 0x12,
                file_end: 0x19,
                kind: RegionKind::Relocated {
                    runtime_origin: Addr(0x0334),
                },
                name: Some("stub".to_string()),
                pre_label: Some("stub_src".to_string()),
                disallow_inward: true,
                disallow_outward: false,
            }))
        );

        // First `Space` on `Partial` promotes to `On`; second `Space` toggles to `Off`.
        h.dialog.start_address_input = "0810".to_string();
        h.dialog.end_address_input = "081F".to_string();
        h.dialog.active_field = AddressRegionField::Isolate;
        h.key(KeyCode::Char(' '));
        assert_eq!(h.dialog.isolation, RegionIsolation::On);
        assert_eq!(
            h.key(KeyCode::Enter),
            WidgetResult::Action(AppAction::UpdateAddressRegion(AddressRegion {
                id: RegionId(2),
                file_start: 0x10,
                file_end: 0x20,
                kind: RegionKind::Relocated {
                    runtime_origin: Addr(0x0334),
                },
                name: Some("stub".to_string()),
                pre_label: Some("stub_src".to_string()),
                disallow_inward: true,
                disallow_outward: true,
            }))
        );

        h.key(KeyCode::Char(' '));
        assert_eq!(h.dialog.isolation, RegionIsolation::Off);
        assert_eq!(
            h.key(KeyCode::Enter),
            WidgetResult::Action(AppAction::UpdateAddressRegion(AddressRegion {
                id: RegionId(2),
                file_start: 0x10,
                file_end: 0x20,
                kind: RegionKind::Relocated {
                    runtime_origin: Addr(0x0334),
                },
                name: Some("stub".to_string()),
                pre_label: Some("stub_src".to_string()),
                disallow_inward: false,
                disallow_outward: false,
            }))
        );

        h.dialog.active_field = AddressRegionField::Delete;
        assert_eq!(
            h.key(KeyCode::Enter),
            WidgetResult::Action(AppAction::RemoveAddressRegion(RegionId(2)))
        );
    }

    #[test]
    fn test_address_region_dialog_edit_non_addressable_preserves_kind() {
        let mut app_state = AppState::new();
        app_state.set_origin(Addr(0x0800));
        app_state.raw_data = vec![0xEA; 0x20];
        app_state.block_types = vec![BlockType::Code; 0x20];

        let non_addressable = AddressRegion {
            id: RegionId(3),
            file_start: 0x04,
            file_end: 0x08,
            kind: RegionKind::NonAddressable,
            name: Some("hdr".to_string()),
            pre_label: None,
            disallow_inward: false,
            disallow_outward: false,
        };
        app_state
            .create_add_region_command(non_addressable.clone())
            .expect("add NA R3")
            .apply(&mut app_state);

        let mut h = DialogHarness::new(
            AddressRegionDialog::new(Some(non_addressable), 0x04, 0x08, Addr(0x0800)),
            app_state,
        );
        assert_eq!(h.dialog.active_field, AddressRegionField::StartAddress);
        let rendered = render_widget_text(&h.dialog, &h.app_state, &mut h.ui_state);
        assert!(
            rendered.contains("Edit Non-Addressable Region (R3)"),
            "NonAddressable edit dialog title missing:\n{rendered}"
        );
        assert!(
            rendered.contains("Mode:            Non-Addressable"),
            "NonAddressable edit dialog should display Mode:\n{rendered}"
        );
        assert!(
            !rendered.contains("Runtime Origin:"),
            "NonAddressable edit dialog must omit Runtime Origin:\n{rendered}"
        );

        assert_eq!(
            h.key(KeyCode::Enter),
            WidgetResult::Action(AppAction::UpdateAddressRegion(AddressRegion {
                id: RegionId(3),
                file_start: 0x04,
                file_end: 0x08,
                kind: RegionKind::NonAddressable,
                name: Some("hdr".to_string()),
                pre_label: None,
                disallow_inward: false,
                disallow_outward: false,
            }))
        );
    }

    #[test]
    fn test_address_region_dialog_cursor_positions_and_80x24_fit() {
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).expect("create 80x24 terminal");

        // 1. Add mode on 80x24 stays compact and unclipped with cursor after RuntimeOrigin.
        let mut add_state = AppState::new();
        add_state.set_origin(Addr(0x0800));
        add_state.raw_data = vec![0xEA; 0x30];
        add_state.block_types = vec![BlockType::Code; 0x30];
        let mut add_h = DialogHarness::new(
            AddressRegionDialog::new(None, 0x10, 0x20, Addr(0x0800)),
            add_state,
        );
        add_h.dialog.runtime_origin_input = "03".to_string();
        terminal
            .draw(|f| {
                add_h
                    .dialog
                    .render(f, f.area(), &add_h.app_state, &mut add_h.ui_state);
            })
            .expect("render Add dialog on 80x24");
        assert_eq!(
            add_h.ui_state.active_dialog_area.height, 10,
            "Add dialog height must stay compact"
        );
        let add_area = add_h.ui_state.active_dialog_area;
        let expected_origin_pos = Position::new(add_area.x + 1 + 18 + 2, add_area.y + 1);
        assert_eq!(
            terminal.get_cursor_position().expect("cursor on Add"),
            expected_origin_pos,
            "Cursor must land right after RuntimeOrigin text"
        );
        let frame_text: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(Cell::symbol)
            .collect();
        assert!(
            frame_text.contains("Relocate Block (Pseudo-PC)"),
            "Add dialog title missing on 80x24 terminal:\n{frame_text}"
        );
        assert!(
            frame_text
                .contains("Tab/Arrows: Navigate | Space: Toggle | Enter: Apply | Esc: Cancel"),
            "Footer hint must not be clipped on 80x24 terminal:\n{frame_text}"
        );

        // 2. Edit mode sets cursor accurately on RuntimeOrigin, StartAddress, EndAddress, and Name.
        let mut app_state = AppState::new();
        app_state.set_origin(Addr(0x0800));
        app_state.raw_data = vec![0xEA; 0x30];
        app_state.block_types = vec![BlockType::Code; 0x30];
        let region = AddressRegion {
            id: RegionId(1),
            file_start: 0x10,
            file_end: 0x20,
            kind: RegionKind::Relocated {
                runtime_origin: Addr(0x0334),
            },
            name: Some("stub".to_string()),
            pre_label: None,
            disallow_inward: false,
            disallow_outward: false,
        };
        app_state
            .create_add_region_command(region.clone())
            .expect("add R1")
            .apply(&mut app_state);
        let mut edit_h = DialogHarness::new(
            AddressRegionDialog::new(Some(region), 0x10, 0x20, Addr(0x0800)),
            app_state,
        );
        for (field, row_offset, prefix_and_len) in [
            (AddressRegionField::RuntimeOrigin, 1u16, 18u16 + 4),
            (AddressRegionField::StartAddress, 2u16, 18u16 + 4),
            (AddressRegionField::EndAddress, 3u16, 18u16 + 4),
            (AddressRegionField::Name, 4u16, 17u16 + 4),
        ] {
            edit_h.dialog.active_field = field;
            terminal
                .draw(|f| {
                    edit_h
                        .dialog
                        .render(f, f.area(), &edit_h.app_state, &mut edit_h.ui_state);
                })
                .expect("render Edit dialog");
            let area = edit_h.ui_state.active_dialog_area;
            let expected = Position::new(area.x + 1 + prefix_and_len, area.y + row_offset);
            assert_eq!(
                terminal.get_cursor_position().expect("cursor on Edit"),
                expected,
                "Cursor position mismatch for {field:?}"
            );
        }
    }

    #[test]
    fn test_address_region_dialog_edit_crossing_64k_preserves_file_offsets() {
        let mut app_state = AppState::new();
        app_state
            .load_binary(Addr(0x0801), vec![0xEA; 0x10000])
            .expect("load 64K fixture");
        app_state.block_types = vec![BlockType::Code; 0x10000];
        let region = AddressRegion {
            id: RegionId(1),
            file_start: 0xF800,
            file_end: 0xF900,
            kind: RegionKind::Relocated {
                runtime_origin: Addr(0x0334),
            },
            name: None,
            pre_label: None,
            disallow_inward: false,
            disallow_outward: false,
        };
        app_state
            .create_add_region_command(region.clone())
            .expect("add R1")
            .apply(&mut app_state);

        let mut h = DialogHarness::new(
            AddressRegionDialog::new(Some(region), 0xF800, 0xF900, Addr(0x0801)),
            app_state,
        );
        assert_eq!(h.dialog.start_address_input, "+$F800");
        assert_eq!(h.dialog.end_address_input, "+$F8FF");

        h.dialog.name_input = "high_bank".to_string();
        assert_eq!(
            h.key(KeyCode::Enter),
            WidgetResult::Action(AppAction::UpdateAddressRegion(AddressRegion {
                id: RegionId(1),
                file_start: 0xF800,
                file_end: 0xF900,
                kind: RegionKind::Relocated {
                    runtime_origin: Addr(0x0334),
                },
                name: Some("high_bank".to_string()),
                pre_label: None,
                disallow_inward: false,
                disallow_outward: false,
            }))
        );
    }
}
