//! Modal dialog for configuring target system, origin, entry point, and auto-analysis on import.

use crate::assets;
use crate::state::actions::AppAction;
use crate::state::{Addr, AppState, EntryAnalysisMode, FileInfo, System};
use crate::theme::Theme;
use crate::ui::widget::{self, DialogButton, Widget, WidgetResult};
use crate::ui_state::UIState;
use crate::utils;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Clear, List, ListItem, ListState, Paragraph};
use regenerator2000_core::navigation;
use regenerator2000_core::parser::cartridge::{self, ImportProfile};
use std::cell::Cell;
use std::sync::OnceLock;

/// Ordered fields when the `< Unpack >` button is visible.
const FIELDS_WITH_UNPACK: [ImportDialogField; 8] = [
    ImportDialogField::System,
    ImportDialogField::Format,
    ImportDialogField::Origin,
    ImportDialogField::EntryPoint,
    ImportDialogField::DisassembleCheckbox,
    ImportDialogField::Confirm,
    ImportDialogField::Unpack,
    ImportDialogField::Cancel,
];

/// Ordered fields when the `< Unpack >` button is hidden.
const FIELDS_WITHOUT_UNPACK: [ImportDialogField; 7] = [
    ImportDialogField::System,
    ImportDialogField::Format,
    ImportDialogField::Origin,
    ImportDialogField::EntryPoint,
    ImportDialogField::DisassembleCheckbox,
    ImportDialogField::Confirm,
    ImportDialogField::Cancel,
];

/// Controls whether the `< Unpack >` action button is displayed in [`ImportContextDialog`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnpackButtonVisibility {
    /// Show the `< Unpack >` button alongside `< Disassemble >` and `< Cancel >`.
    Shown,
    /// Hide the `< Unpack >` button, showing only `< Confirm >` and `< Cancel >`.
    Hidden,
}

/// Direction to step when cycling focus fields or profile selectors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StepDirection {
    Forward,
    Backward,
}

/// Focusable form fields in [`ImportContextDialog`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportDialogField {
    /// Target Commodore 8-bit system selector (`System: < ... >`).
    System,
    /// Cartridge or binary import profile selector (`Format: < ... >`).
    Format,
    /// Hexadecimal load origin address input (`Origin Address: $...`).
    Origin,
    /// Hexadecimal entry point address input (`Entry Point Address: $...`).
    EntryPoint,
    /// Entry-point auto-disassembly checkbox (`[X] Disassemble from Entry Point Address`).
    DisassembleCheckbox,
    /// Primary confirmation button (`< Confirm >` or `< Disassemble >`).
    Confirm,
    /// Unpack button (`< Unpack >`), shown only when packing or high entropy is detected.
    Unpack,
    /// Cancel button (`< Cancel >`).
    Cancel,
}

impl ImportDialogField {
    /// Returns the ordered focusable fields for the given unpack button visibility.
    #[must_use]
    pub const fn visible_fields(visibility: UnpackButtonVisibility) -> &'static [Self] {
        match visibility {
            UnpackButtonVisibility::Shown => &FIELDS_WITH_UNPACK,
            UnpackButtonVisibility::Hidden => &FIELDS_WITHOUT_UNPACK,
        }
    }
}

/// Parameters for constructing an [`ImportContextDialog`].
#[derive(Debug, Clone, Copy, Default)]
pub struct ImportContextDialogParams<'ctx> {
    /// Active target system name (e.g., `"Commodore 64"`).
    pub current_system: &'ctx str,
    /// Current binary load origin address.
    pub current_origin: Addr,
    /// Optional suggested execution entry point address.
    pub suggested_entry: Option<Addr>,
    /// Optional suggested target system inferred by the loader.
    pub suggested_system: Option<&'ctx System>,
    /// Measured Shannon entropy warning, if computed.
    pub entropy: Option<f32>,
    /// Detected packer name when a packer signature matches.
    pub packer_name: Option<&'ctx str>,
    /// Suggested or currently active cartridge import profile.
    pub suggested_import_profile: ImportProfile,
    /// Optional cartridge hardware or vector diagnostic hint.
    pub cartridge_hint: Option<&'ctx str>,
}

/// Modal dialog for setting target platform, import format, load origin, entry point,
/// and analysis mode when importing or resetting a binary context.
pub struct ImportContextDialog {
    /// Available Commodore 8-bit system names shown in the selector list.
    pub systems: Vec<String>,
    /// Index of the selected system in [`Self::systems`].
    pub selected_system_idx: usize,
    /// Selected cartridge or binary import layout profile.
    pub import_profile: ImportProfile,
    /// Hex load origin address input string.
    pub origin_input: String,
    /// Hex entry point address input string.
    pub start_input: String,
    /// Initial analysis mode for the imported binary.
    pub entry_mode: EntryAnalysisMode,
    /// Currently focused form field.
    pub active_field: ImportDialogField,
    /// Measured Shannon entropy of the loaded binary, if computed.
    pub entropy: Option<f32>,
    /// Detected packer name when a packer signature matches.
    pub packer_name: Option<String>,
    /// Optional cartridge vector summary or warning hint shown in the footer.
    pub cartridge_hint: Option<String>,
    /// Baseline system captured before switching to a cartridge [`ImportProfile`].
    pub baseline_system: System,
    /// Baseline load origin captured before switching to a cartridge [`ImportProfile`].
    pub baseline_origin: Addr,
    /// Baseline entry point captured before switching to a cartridge [`ImportProfile`].
    pub baseline_entry: Addr,
    /// Whether the system selector dropdown popup is currently open.
    pub is_selecting_system: bool,
    /// True when opened on `System::C16`, which maps to `"Commodore Plus4"` in the dropdown.
    preserved_c16: bool,
    /// Cached [`AppState::file_info`] so rendering does not re-scan CRC32/entropy/packers every tick.
    file_info: OnceLock<FileInfo>,
    dialog_area: Cell<Rect>,
    popup_area: Cell<Rect>,
    popup_offset: Cell<usize>,
    system_area: Cell<Rect>,
    system_dec_area: Cell<Rect>,
    system_inc_area: Cell<Rect>,
    format_area: Cell<Rect>,
    format_dec_area: Cell<Rect>,
    origin_area: Cell<Rect>,
    entry_area: Cell<Rect>,
    checkbox_area: Cell<Rect>,
    confirm_btn_area: Cell<Rect>,
    unpack_btn_area: Cell<Rect>,
    cancel_btn_area: Cell<Rect>,
}

impl ImportContextDialog {
    /// Creates an [`ImportContextDialog`] pre-populated with system, format, address, and packer hints.
    #[must_use]
    pub fn new(params: ImportContextDialogParams<'_>) -> Self {
        let systems = assets::available_systems();
        let target_system = params
            .suggested_system
            .map_or(params.current_system, System::as_str);
        let has_native_c16 = systems.iter().any(|p| p == System::C16_NAME);
        let preserved_c16 = target_system == System::C16_NAME && !has_native_c16;
        // `System::C16` has no dedicated asset file in `available_systems()`; fall back to
        // `Commodore Plus4` so reopening a C16 cartridge context does not land on index 0 (`C128`).
        let selected_system_idx = systems
            .iter()
            .position(|p| p == target_system)
            .or_else(|| {
                preserved_c16
                    .then(|| systems.iter().position(|p| p == System::PLUS4_NAME))
                    .flatten()
            })
            .unwrap_or(0);

        let baseline_system = params
            .suggested_system
            .cloned()
            .or_else(|| preserved_c16.then_some(System::C16))
            .or_else(|| {
                systems
                    .get(selected_system_idx)
                    .map(|name| System::from(name.as_str()))
            })
            .unwrap_or_else(|| System::from(params.current_system));
        let baseline_origin = params.current_origin;
        let baseline_entry = params.suggested_entry.unwrap_or(params.current_origin);

        let packer_str: Option<String> = params.packer_name.map(str::to_string);
        let show_unpack = params.entropy.is_some() || packer_str.is_some();
        let active_field = if show_unpack {
            ImportDialogField::Unpack
        } else {
            ImportDialogField::Confirm
        };

        Self {
            systems,
            selected_system_idx,
            import_profile: params.suggested_import_profile,
            origin_input: format!("{:04X}", baseline_origin.0),
            start_input: format!("{:04X}", baseline_entry.0),
            entry_mode: EntryAnalysisMode::AnalyzeAndLabel,
            active_field,
            entropy: params.entropy,
            packer_name: packer_str,
            cartridge_hint: params.cartridge_hint.map(str::to_string),
            baseline_system,
            baseline_origin,
            baseline_entry,
            is_selecting_system: false,
            preserved_c16,
            file_info: OnceLock::new(),
            dialog_area: Cell::new(Rect::default()),
            popup_area: Cell::new(Rect::default()),
            popup_offset: Cell::new(0),
            system_area: Cell::new(Rect::default()),
            system_dec_area: Cell::new(Rect::default()),
            system_inc_area: Cell::new(Rect::default()),
            format_area: Cell::new(Rect::default()),
            format_dec_area: Cell::new(Rect::default()),
            origin_area: Cell::new(Rect::default()),
            entry_area: Cell::new(Rect::default()),
            checkbox_area: Cell::new(Rect::default()),
            confirm_btn_area: Cell::new(Rect::default()),
            unpack_btn_area: Cell::new(Rect::default()),
            cancel_btn_area: Cell::new(Rect::default()),
        }
    }

    /// Returns the cached [`FileInfo`] for `app_state`, computing it at most once per dialog.
    #[must_use]
    fn cached_file_info(&self, app_state: &AppState) -> &FileInfo {
        self.file_info.get_or_init(|| app_state.file_info())
    }

    /// Returns `true` when high entropy or a known packer warrants displaying `< Unpack >`.
    #[must_use]
    fn show_unpack(&self, app_state: &AppState) -> bool {
        self.entropy.is_some()
            || self.packer_name.is_some()
            || self.cached_file_info(app_state).is_packed
    }

    /// Returns whether the `< Unpack >` button is currently visible.
    #[must_use]
    fn unpack_visibility(&self, app_state: &AppState) -> UnpackButtonVisibility {
        if self.show_unpack(app_state) {
            UnpackButtonVisibility::Shown
        } else {
            UnpackButtonVisibility::Hidden
        }
    }

    /// Returns the currently highlighted target [`System`].
    #[must_use]
    fn selected_system(&self) -> Option<System> {
        self.systems.get(self.selected_system_idx).map(|name| {
            if self.preserved_c16 && name == System::PLUS4_NAME {
                System::C16
            } else {
                System::from(name.as_str())
            }
        })
    }

    /// Resets `import_profile` to [`ImportProfile::Standard`] and restores baseline addresses when
    /// switching to a target [`System`] that does not support the active cartridge profile.
    fn sync_profile_with_selected_system(&mut self) {
        if self
            .systems
            .get(self.selected_system_idx)
            .map(String::as_str)
            != Some(System::PLUS4_NAME)
        {
            self.preserved_c16 = false;
        }
        if let Some(sys) = self.selected_system()
            && !self.import_profile.is_compatible_with_system(&sys)
        {
            self.import_profile = ImportProfile::Standard;
            self.cartridge_hint = None;
            self.origin_input = format!("{:04X}", self.baseline_origin.0);
            self.start_input = format!("{:04X}", self.baseline_entry.0);
        }
    }

    /// Cycles [`Self::import_profile`] across profiles compatible with the active target [`System`].
    fn cycle_import_profile(&mut self, data: &[u8], direction: StepDirection) {
        let active_system = self
            .selected_system()
            .unwrap_or_else(|| self.baseline_system.clone());
        let profiles = ImportProfile::profiles_for_system(&active_system);
        // Single-profile targets (`PET`, `1541`) have nothing to cycle; return early to preserve user edits.
        if profiles.len() <= 1 {
            return;
        }
        let current_idx = profiles
            .iter()
            .position(|&p| p == self.import_profile)
            .unwrap_or(0);
        let next_idx = match direction {
            StepDirection::Forward => (current_idx + 1) % profiles.len(),
            StepDirection::Backward if current_idx == 0 => profiles.len() - 1,
            StepDirection::Backward => current_idx - 1,
        };
        let next_profile = profiles[next_idx];

        // Snapshot user-edited/baseline values before leaving `Standard` so cycling back restores them.
        if self.import_profile == ImportProfile::Standard && next_profile != ImportProfile::Standard
        {
            if let Some(sys) = self.selected_system() {
                self.baseline_system = sys;
            }
            if let Ok(origin) = u16::from_str_radix(&self.origin_input, 16) {
                self.baseline_origin = Addr(origin);
            }
            if let Ok(entry) = u16::from_str_radix(&self.start_input, 16) {
                self.baseline_entry = Addr(entry);
            }
        }

        self.import_profile = next_profile;
        let resolution = cartridge::resolve_for_profile(
            data,
            &self.baseline_system,
            self.baseline_origin,
            self.baseline_entry,
            next_profile,
        );

        if let Some(sys) = resolution.suggested_system
            && let Some(idx) = self.systems.iter().position(|s| s == sys.as_str())
        {
            self.selected_system_idx = idx;
        }
        self.origin_input = format!("{:04X}", resolution.origin.0);
        self.start_input = format!("{:04X}", resolution.entry_point.0);
        self.cartridge_hint = resolution.hint;
    }

    /// Moves focus to the next or previous visible form field, wrapping at list bounds.
    fn step_field(&mut self, visibility: UnpackButtonVisibility, direction: StepDirection) {
        let fields = ImportDialogField::visible_fields(visibility);
        let current_idx = fields
            .iter()
            .position(|&f| f == self.active_field)
            .unwrap_or(0);
        let next_idx = match direction {
            StepDirection::Forward => (current_idx + 1) % fields.len(),
            StepDirection::Backward if current_idx == 0 => fields.len() - 1,
            StepDirection::Backward => current_idx - 1,
        };
        self.active_field = fields[next_idx];
    }

    fn step_system_idx(&mut self, direction: StepDirection) {
        if self.systems.is_empty() {
            return;
        }
        self.selected_system_idx = match direction {
            StepDirection::Forward => (self.selected_system_idx + 1) % self.systems.len(),
            StepDirection::Backward if self.selected_system_idx == 0 => self.systems.len() - 1,
            StepDirection::Backward => self.selected_system_idx - 1,
        };
    }

    fn toggle_entry_mode(&mut self) {
        self.entry_mode = match self.entry_mode {
            EntryAnalysisMode::AnalyzeAndLabel => EntryAnalysisMode::SkipEntryAnalysis,
            EntryAnalysisMode::SkipEntryAnalysis => EntryAnalysisMode::AnalyzeAndLabel,
        };
    }

    fn execute_unpack(&self, app_state: &mut AppState, ui_state: &mut UIState) -> WidgetResult {
        if let Some(sys) = self.selected_system() {
            app_state.settings.system = sys;
        }
        if let Ok(new_origin) = u16::from_str_radix(&self.origin_input, 16) {
            app_state.set_origin(Addr(new_origin));
        }
        if let Ok(new_start) = u16::from_str_radix(&self.start_input, 16) {
            app_state.entry_point = Some(Addr(new_start));
        }
        ui_state.pending_unpack_entry_mode = Some(self.entry_mode);
        ui_state.set_status_message("Unpacking...");
        WidgetResult::Action(AppAction::UnpackBinary)
    }

    fn execute_confirm(&self, app_state: &mut AppState, ui_state: &mut UIState) -> WidgetResult {
        let Ok(new_origin) = u16::from_str_radix(&self.origin_input, 16) else {
            ui_state.set_status_message("Invalid Origin Address");
            return WidgetResult::Handled;
        };
        if (new_origin as usize) + app_state.raw_data.len() > 0x10000 {
            ui_state.set_status_message("Origin out of range: binary exceeds $FFFF");
            return WidgetResult::Handled;
        }
        let Ok(new_start) = u16::from_str_radix(&self.start_input, 16) else {
            ui_state.set_status_message("Invalid Start Address");
            return WidgetResult::Handled;
        };

        let system = self.selected_system().unwrap_or_default();
        let origin = Addr(new_origin);
        let entry_addr = Addr(new_start);

        app_state.apply_import_context_with_profile(
            system,
            origin,
            entry_addr,
            self.entry_mode,
            self.import_profile,
        );
        navigation::perform_jump_to_address_no_history(app_state, &mut ui_state.core, entry_addr);
        ui_state.sync_core_to_tui();
        ui_state.set_status_message("Context applied");

        WidgetResult::Close
    }
}

/// Returns the text [`Style`] for a dialog field depending on focus state.
#[must_use]
fn field_style(selected: bool, theme: &Theme) -> Style {
    if selected {
        Style::default()
            .fg(theme.highlight_fg)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(theme.dialog_fg)
    }
}

impl Widget for ImportContextDialog {
    fn render(&self, f: &mut Frame, area: Rect, app_state: &AppState, ui_state: &mut UIState) {
        let theme = &ui_state.theme;
        let block = widget::create_dialog_block(" Import Context Setup ", theme);

        let packer = self
            .packer_name
            .as_deref()
            .or_else(|| self.cached_file_info(app_state).packer_name);

        let warn_msg = match (self.entropy, packer) {
            (Some(ent), Some(packer)) => Some(format!(
                "[!] High Entropy ({ent:.2}). Packed with {packer}."
            )),
            (Some(ent), None) => Some(format!(
                "[!] High Entropy ({ent:.2}). Possibly packed or compressed."
            )),
            (None, Some(packer)) => Some(format!("[!] Packed with {packer}.")),
            (None, None) => None,
        };

        let show_unpack = self.show_unpack(app_state);
        let has_footer = warn_msg.is_some() || self.cartridge_hint.is_some();

        // Dialog fits content: 11 inner rows + 2 borders (+1 when footer warning/hint is shown).
        let min_height = if has_footer { 14 } else { 13 };
        let area = utils::centered_rect_adaptive(60, 56, 0, min_height, area);
        self.dialog_area.set(area);
        self.popup_area.set(Rect::default());
        self.unpack_btn_area.set(Rect::default());
        ui_state.active_dialog_area = area;
        f.render_widget(Clear, area);
        f.render_widget(block.clone(), area);

        let inner = block.inner(area);

        let layout = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(1), // 0: Spacer
                Constraint::Length(1), // 1: System
                Constraint::Length(1), // 2: Format
                Constraint::Length(1), // 3: Spacer
                Constraint::Length(1), // 4: Origin
                Constraint::Length(1), // 5: Entry Point
                Constraint::Length(1), // 6: Spacer
                Constraint::Length(1), // 7: Checkbox
                Constraint::Length(1), // 8: Spacer
                Constraint::Length(1), // 9: Buttons
                Constraint::Min(1),    // 10: Footer (packer warning or cartridge hint)
            ])
            .split(inner);

        // --- 1. System ---
        let system_selected = self.active_field == ImportDialogField::System;
        let system_name = self
            .systems
            .get(self.selected_system_idx)
            .map_or("", String::as_str);
        let system_value = format!("< {system_name} >");
        let (sys_dec, sys_inc) =
            widget::angle_bracket_rects(layout[1], &format!("System: {system_value}"));
        self.system_area.set(layout[1]);
        self.system_dec_area.set(sys_dec);
        self.system_inc_area.set(sys_inc);
        let system_text = Line::from(vec![
            Span::raw("System: "),
            Span::styled(system_value, field_style(system_selected, theme)),
        ]);
        f.render_widget(Paragraph::new(system_text), layout[1]);

        // --- 2. Format ---
        let format_selected = self.active_field == ImportDialogField::Format;
        let format_value = format!("< {} >", self.import_profile.label());
        let (fmt_dec, _) =
            widget::angle_bracket_rects(layout[2], &format!("Format: {format_value}"));
        self.format_area.set(layout[2]);
        self.format_dec_area.set(fmt_dec);
        let format_text = Line::from(vec![
            Span::raw("Format: "),
            Span::styled(format_value, field_style(format_selected, theme)),
        ]);
        f.render_widget(Paragraph::new(format_text), layout[2]);

        // --- 3. Origin ---
        self.origin_area.set(layout[4]);
        let origin_selected = self.active_field == ImportDialogField::Origin;
        let origin_text = Line::from(vec![
            Span::raw("Origin Address: "),
            Span::styled(
                format!("${}", self.origin_input),
                field_style(origin_selected, theme),
            ),
        ]);
        f.render_widget(Paragraph::new(origin_text), layout[4]);

        // --- 4. Entry Point Address ---
        self.entry_area.set(layout[5]);
        let start_selected = self.active_field == ImportDialogField::EntryPoint;
        let start_text = Line::from(vec![
            Span::raw("Entry Point Address: "),
            Span::styled(
                format!("${}", self.start_input),
                field_style(start_selected, theme),
            ),
        ]);
        f.render_widget(Paragraph::new(start_text), layout[5]);

        // --- 5. Checkbox ---
        self.checkbox_area.set(layout[7]);
        let checkbox_selected = self.active_field == ImportDialogField::DisassembleCheckbox;
        let checkbox_text = Line::from(vec![
            Span::styled(
                if self.entry_mode == EntryAnalysisMode::AnalyzeAndLabel {
                    "[X]"
                } else {
                    "[ ]"
                },
                field_style(checkbox_selected, theme),
            ),
            Span::raw(" Disassemble from Entry Point Address"),
        ]);
        f.render_widget(Paragraph::new(checkbox_text), layout[7]);

        // --- Buttons ---
        let confirm_label = if show_unpack {
            " < Disassemble > "
        } else {
            "  < Confirm >  "
        };
        let mut buttons = vec![DialogButton {
            label: confirm_label,
            active: self.active_field == ImportDialogField::Confirm,
            focused_fg: theme.highlight_fg,
            unfocused_fg: theme.dialog_fg,
        }];
        let gap = if show_unpack {
            buttons.push(DialogButton {
                label: " < Unpack > ",
                active: self.active_field == ImportDialogField::Unpack,
                focused_fg: theme.highlight_fg,
                unfocused_fg: theme.dialog_fg,
            });
            buttons.push(DialogButton {
                label: " < Cancel > ",
                active: self.active_field == ImportDialogField::Cancel,
                focused_fg: theme.highlight_fg,
                unfocused_fg: theme.dialog_fg,
            });
            "  "
        } else {
            buttons.push(DialogButton {
                label: "  < Cancel >  ",
                active: self.active_field == ImportDialogField::Cancel,
                focused_fg: theme.highlight_fg,
                unfocused_fg: theme.dialog_fg,
            });
            "    "
        };
        let rects =
            widget::render_dialog_buttons(f, layout[9], ui_state, &buttons, Alignment::Left, gap);
        self.confirm_btn_area
            .set(rects.first().copied().unwrap_or_default());
        if show_unpack {
            self.unpack_btn_area
                .set(rects.get(1).copied().unwrap_or_default());
            self.cancel_btn_area
                .set(rects.get(2).copied().unwrap_or_default());
        } else {
            self.unpack_btn_area.set(Rect::default());
            self.cancel_btn_area
                .set(rects.get(1).copied().unwrap_or_default());
        }

        // --- Footer: High Entropy / Packer Warning (takes precedence) or Cartridge Hint ---
        let footer = if let Some(msg) = warn_msg {
            Some((
                msg,
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            ))
        } else {
            self.cartridge_hint.as_ref().map(|hint| {
                if hint.starts_with("[!]") {
                    (
                        hint.clone(),
                        Style::default()
                            .fg(Color::Yellow)
                            .add_modifier(Modifier::BOLD),
                    )
                } else {
                    (format!("[i] {hint}"), Style::default().fg(theme.dialog_fg))
                }
            })
        };
        if let Some((msg, style)) = footer {
            let footer_text = Text::from(vec![Line::from(Span::styled(msg, style))]);
            f.render_widget(
                Paragraph::new(footer_text).alignment(Alignment::Center),
                layout[10],
            );
        }

        // System Popup
        if self.is_selecting_system {
            let popup_area = utils::centered_rect_adaptive(40, 50, 50, 10, area);
            self.popup_area.set(popup_area);
            ui_state.active_dialog_area = popup_area;
            f.render_widget(Clear, popup_area);
            let block = widget::create_dialog_block(" Select System ", theme);

            let list_items: Vec<ListItem> = self
                .systems
                .iter()
                .enumerate()
                .map(|(i, p)| {
                    let is_selected = self.selected_system_idx == i;
                    let style = if is_selected {
                        Style::default()
                            .bg(theme.menu_selected_bg)
                            .fg(theme.menu_selected_fg)
                    } else {
                        Style::default().bg(theme.menu_bg).fg(theme.menu_fg)
                    };
                    ListItem::new(p.clone()).style(style)
                })
                .collect();

            let mut list_state = ListState::default();
            list_state.select(Some(self.selected_system_idx));

            let list = List::new(list_items)
                .block(block)
                .highlight_style(Style::default().add_modifier(Modifier::BOLD));
            f.render_stateful_widget(list, popup_area, &mut list_state);
            self.popup_offset.set(list_state.offset());
        }

        // Offset by label + '$' prefix widths (`"Origin Address: $"` = 17, `"Entry Point Address: $"` = 22).
        if origin_selected && layout[4].width > 17 && layout[4].height > 0 {
            let cursor_x = (layout[4].x + 17 + self.origin_input.chars().count() as u16)
                .min(layout[4].right().saturating_sub(1));
            f.set_cursor_position((cursor_x, layout[4].y));
        } else if start_selected && layout[5].width > 22 && layout[5].height > 0 {
            let cursor_x = (layout[5].x + 22 + self.start_input.chars().count() as u16)
                .min(layout[5].right().saturating_sub(1));
            f.set_cursor_position((cursor_x, layout[5].y));
        }
    }

    fn handle_input(
        &mut self,
        key: KeyEvent,
        app_state: &mut AppState,
        ui_state: &mut UIState,
    ) -> WidgetResult {
        if self.is_selecting_system {
            match key.code {
                KeyCode::Esc | KeyCode::Enter => {
                    self.is_selecting_system = false;
                    self.sync_profile_with_selected_system();
                    return WidgetResult::Handled;
                }
                KeyCode::Up => {
                    self.step_system_idx(StepDirection::Backward);
                    return WidgetResult::Handled;
                }
                KeyCode::Down => {
                    self.step_system_idx(StepDirection::Forward);
                    return WidgetResult::Handled;
                }
                _ => return WidgetResult::Handled,
            }
        }

        let unpack_visibility = self.unpack_visibility(app_state);
        let show_unpack = unpack_visibility == UnpackButtonVisibility::Shown;

        match key.code {
            KeyCode::Esc => {
                ui_state.set_status_message("Ready");
                WidgetResult::Close
            }
            KeyCode::Tab | KeyCode::Down => {
                self.step_field(unpack_visibility, StepDirection::Forward);
                WidgetResult::Handled
            }
            KeyCode::BackTab | KeyCode::Up => {
                self.step_field(unpack_visibility, StepDirection::Backward);
                WidgetResult::Handled
            }
            KeyCode::Left => {
                match self.active_field {
                    ImportDialogField::System if !self.systems.is_empty() => {
                        self.step_system_idx(StepDirection::Backward);
                        self.sync_profile_with_selected_system();
                    }
                    ImportDialogField::Format => {
                        self.cycle_import_profile(&app_state.raw_data, StepDirection::Backward);
                    }
                    ImportDialogField::Unpack if show_unpack => {
                        self.active_field = ImportDialogField::Confirm;
                    }
                    ImportDialogField::Cancel => {
                        self.active_field = if show_unpack {
                            ImportDialogField::Unpack
                        } else {
                            ImportDialogField::Confirm
                        };
                    }
                    _ => {}
                }
                WidgetResult::Handled
            }
            KeyCode::Right => {
                match self.active_field {
                    ImportDialogField::System if !self.systems.is_empty() => {
                        self.step_system_idx(StepDirection::Forward);
                        self.sync_profile_with_selected_system();
                    }
                    ImportDialogField::Format => {
                        self.cycle_import_profile(&app_state.raw_data, StepDirection::Forward);
                    }
                    ImportDialogField::Confirm => {
                        self.active_field = if show_unpack {
                            ImportDialogField::Unpack
                        } else {
                            ImportDialogField::Cancel
                        };
                    }
                    ImportDialogField::Unpack if show_unpack => {
                        self.active_field = ImportDialogField::Cancel;
                    }
                    _ => {}
                }
                WidgetResult::Handled
            }
            KeyCode::Backspace => {
                match self.active_field {
                    ImportDialogField::Origin => {
                        self.origin_input.pop();
                    }
                    ImportDialogField::EntryPoint => {
                        self.start_input.pop();
                    }
                    _ => {}
                }
                WidgetResult::Handled
            }
            KeyCode::Char(' ') | KeyCode::Enter => {
                if key.code == KeyCode::Char(' ')
                    && matches!(
                        self.active_field,
                        ImportDialogField::Origin | ImportDialogField::EntryPoint
                    )
                {
                    return WidgetResult::Handled;
                }

                match self.active_field {
                    ImportDialogField::DisassembleCheckbox => {
                        self.toggle_entry_mode();
                        WidgetResult::Handled
                    }
                    ImportDialogField::System => {
                        self.is_selecting_system = true;
                        WidgetResult::Handled
                    }
                    ImportDialogField::Format => {
                        self.cycle_import_profile(&app_state.raw_data, StepDirection::Forward);
                        WidgetResult::Handled
                    }
                    ImportDialogField::Unpack if show_unpack => {
                        self.execute_unpack(app_state, ui_state)
                    }
                    ImportDialogField::Cancel => WidgetResult::Close,
                    ImportDialogField::Origin
                    | ImportDialogField::EntryPoint
                    | ImportDialogField::Confirm
                    | ImportDialogField::Unpack => self.execute_confirm(app_state, ui_state),
                }
            }
            KeyCode::Char(c)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                if c.is_ascii_hexdigit() {
                    if self.active_field == ImportDialogField::Origin && self.origin_input.len() < 4
                    {
                        self.origin_input.push(c.to_ascii_uppercase());
                    } else if self.active_field == ImportDialogField::EntryPoint
                        && self.start_input.len() < 4
                    {
                        self.start_input.push(c.to_ascii_uppercase());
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
        if dialog_area.width == 0 || dialog_area.height == 0 {
            return WidgetResult::Handled;
        }

        if self.is_selecting_system {
            match mouse.kind {
                MouseEventKind::ScrollUp => self.step_system_idx(StepDirection::Backward),
                MouseEventKind::ScrollDown => self.step_system_idx(StepDirection::Forward),
                MouseEventKind::Down(MouseButton::Left) => {
                    let popup_area = self.popup_area.get();
                    if widget::is_close_button_click(popup_area, mouse)
                        || !widget::rect_contains(popup_area, mouse.column, mouse.row)
                    {
                        self.is_selecting_system = false;
                        self.sync_profile_with_selected_system();
                    } else if let Some(idx) =
                        widget::popup_clicked_index(popup_area, self.popup_offset.get(), mouse)
                        && idx < self.systems.len()
                    {
                        self.selected_system_idx = idx;
                        self.is_selecting_system = false;
                        self.sync_profile_with_selected_system();
                    }
                }
                _ => {}
            }
            return WidgetResult::Handled;
        }

        let unpack_visibility = self.unpack_visibility(app_state);
        let show_unpack = unpack_visibility == UnpackButtonVisibility::Shown;

        match mouse.kind {
            MouseEventKind::ScrollUp => {
                self.step_field(unpack_visibility, StepDirection::Backward);
                WidgetResult::Handled
            }
            MouseEventKind::ScrollDown => {
                self.step_field(unpack_visibility, StepDirection::Forward);
                WidgetResult::Handled
            }
            MouseEventKind::Down(MouseButton::Left) => {
                if !widget::rect_contains(dialog_area, mouse.column, mouse.row) {
                    ui_state.set_status_message("Ready");
                    return WidgetResult::Close;
                }
                if widget::rect_contains(self.system_dec_area.get(), mouse.column, mouse.row) {
                    self.active_field = ImportDialogField::System;
                    self.step_system_idx(StepDirection::Backward);
                    self.sync_profile_with_selected_system();
                } else if widget::rect_contains(self.system_inc_area.get(), mouse.column, mouse.row)
                {
                    self.active_field = ImportDialogField::System;
                    self.step_system_idx(StepDirection::Forward);
                    self.sync_profile_with_selected_system();
                } else if widget::rect_contains(self.system_area.get(), mouse.column, mouse.row) {
                    self.active_field = ImportDialogField::System;
                    self.is_selecting_system = true;
                } else if widget::rect_contains(self.format_dec_area.get(), mouse.column, mouse.row)
                {
                    self.active_field = ImportDialogField::Format;
                    self.cycle_import_profile(&app_state.raw_data, StepDirection::Backward);
                } else if widget::rect_contains(self.format_area.get(), mouse.column, mouse.row) {
                    self.active_field = ImportDialogField::Format;
                    self.cycle_import_profile(&app_state.raw_data, StepDirection::Forward);
                } else if widget::rect_contains(self.origin_area.get(), mouse.column, mouse.row) {
                    self.active_field = ImportDialogField::Origin;
                } else if widget::rect_contains(self.entry_area.get(), mouse.column, mouse.row) {
                    self.active_field = ImportDialogField::EntryPoint;
                } else if widget::rect_contains(self.checkbox_area.get(), mouse.column, mouse.row) {
                    self.active_field = ImportDialogField::DisassembleCheckbox;
                    self.toggle_entry_mode();
                } else if widget::rect_contains(
                    self.confirm_btn_area.get(),
                    mouse.column,
                    mouse.row,
                ) {
                    self.active_field = ImportDialogField::Confirm;
                    return self.execute_confirm(app_state, ui_state);
                } else if show_unpack
                    && widget::rect_contains(self.unpack_btn_area.get(), mouse.column, mouse.row)
                {
                    self.active_field = ImportDialogField::Unpack;
                    return self.execute_unpack(app_state, ui_state);
                } else if widget::rect_contains(self.cancel_btn_area.get(), mouse.column, mouse.row)
                {
                    self.active_field = ImportDialogField::Cancel;
                    ui_state.set_status_message("Ready");
                    return WidgetResult::Close;
                }
                WidgetResult::Handled
            }
            _ => WidgetResult::Handled,
        }
    }

    fn handle_close_click(&mut self) -> WidgetResult {
        if self.is_selecting_system {
            self.is_selecting_system = false;
            self.sync_profile_with_selected_system();
            WidgetResult::Handled
        } else {
            WidgetResult::Close
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::actions::AppAction;
    use crate::theme::Theme;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use ratatui::Terminal;
    use ratatui::backend::{Backend, TestBackend};
    use ratatui::buffer::Cell;
    use ratatui::layout::Position;
    use regenerator2000_core::commands::Command;
    use regenerator2000_core::state::{BlockType, LabelKind};
    use regenerator2000_unpacker::{BoundSource, ExitReason, UnpackReport, UnpackResult};

    fn render_buffer_text(terminal: &Terminal<TestBackend>) -> String {
        terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(Cell::symbol)
            .collect()
    }

    fn make_ultimax_8k_rom(nmi: u16, reset: u16, irq: u16) -> Vec<u8> {
        let mut rom = vec![0x00; 0x2000];
        let r_off = usize::from(reset.wrapping_sub(0xE000));
        if r_off + 2 < 0x1FFA {
            rom[r_off] = 0x78; // SEI
            rom[r_off + 1] = 0x60; // RTS
        }
        let n_off = usize::from(nmi.wrapping_sub(0xE000));
        if n_off < 0x1FFA {
            rom[n_off] = 0x40; // RTI
        }
        let i_off = usize::from(irq.wrapping_sub(0xE000));
        if i_off < 0x1FFA {
            rom[i_off] = 0x40; // RTI
        }
        rom[0x1FFA..0x1FFC].copy_from_slice(&nmi.to_le_bytes());
        rom[0x1FFC..0x1FFE].copy_from_slice(&reset.to_le_bytes());
        rom[0x1FFE..0x2000].copy_from_slice(&irq.to_le_bytes());
        rom
    }

    #[test]
    fn test_import_context_dialog_new_packed_default_focus() {
        let dialog = ImportContextDialog::new(ImportContextDialogParams {
            current_system: System::C64_NAME,
            current_origin: Addr(0x0801),
            suggested_entry: Some(Addr(0x080D)),
            suggested_system: None,
            entropy: Some(7.55),
            packer_name: Some("Exomizer 3.x"),
            suggested_import_profile: ImportProfile::Standard,
            cartridge_hint: None,
        });
        assert_eq!(dialog.entropy, Some(7.55));
        assert_eq!(dialog.packer_name.as_deref(), Some("Exomizer 3.x"));
        assert_eq!(dialog.active_field, ImportDialogField::Unpack);
    }

    #[test]
    fn test_import_context_dialog_new_unpacked_default_focus() {
        let dialog = ImportContextDialog::new(ImportContextDialogParams {
            current_system: System::C64_NAME,
            current_origin: Addr(0x0801),
            suggested_entry: Some(Addr(0x080D)),
            suggested_system: None,
            entropy: None,
            packer_name: None,
            suggested_import_profile: ImportProfile::Standard,
            cartridge_hint: None,
        });
        assert_eq!(dialog.entropy, None);
        assert_eq!(dialog.packer_name, None);
        assert_eq!(dialog.active_field, ImportDialogField::Confirm);
    }

    #[test]
    fn test_import_context_dialog_unpack_action() {
        let mut dialog = ImportContextDialog::new(ImportContextDialogParams {
            current_system: System::C64_NAME,
            current_origin: Addr(0x0801),
            suggested_entry: Some(Addr(0x080D)),
            suggested_system: None,
            entropy: Some(7.55),
            packer_name: Some("Exomizer 3.x"),
            suggested_import_profile: ImportProfile::Standard,
            cartridge_hint: None,
        });
        let mut app_state = AppState::new();
        let mut ui_state = UIState::new(Theme::default());

        // Focused on Unpack. Pressing Enter should record AnalyzeAndLabel and trigger UnpackBinary.
        let key = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        let result = dialog.handle_input(key, &mut app_state, &mut ui_state);

        assert_eq!(result, WidgetResult::Action(AppAction::UnpackBinary));
        assert_eq!(
            ui_state.pending_unpack_entry_mode,
            Some(EntryAnalysisMode::AnalyzeAndLabel)
        );

        // Toggle checkbox off with Space, then press Enter on Unpack.
        dialog.active_field = ImportDialogField::DisassembleCheckbox;
        dialog.handle_input(
            KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.entry_mode, EntryAnalysisMode::SkipEntryAnalysis);

        dialog.active_field = ImportDialogField::Unpack;
        let result = dialog.handle_input(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(result, WidgetResult::Action(AppAction::UnpackBinary));
        assert_eq!(
            ui_state.pending_unpack_entry_mode,
            Some(EntryAnalysisMode::SkipEntryAnalysis)
        );
    }

    #[test]
    fn test_import_context_dialog_button_navigation() {
        let mut dialog = ImportContextDialog::new(ImportContextDialogParams {
            current_system: System::C64_NAME,
            current_origin: Addr(0x0801),
            suggested_entry: Some(Addr(0x080D)),
            suggested_system: None,
            entropy: Some(7.55),
            packer_name: Some("Exomizer 3.x"),
            suggested_import_profile: ImportProfile::Standard,
            cartridge_hint: None,
        });
        let mut app_state = AppState::new();
        let mut ui_state = UIState::new(Theme::default());

        assert_eq!(dialog.active_field, ImportDialogField::Unpack);

        // Left -> Confirm (< Disassemble >)
        dialog.handle_input(
            KeyEvent::new(KeyCode::Left, KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.active_field, ImportDialogField::Confirm);

        // Right -> Unpack
        dialog.handle_input(
            KeyEvent::new(KeyCode::Right, KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.active_field, ImportDialogField::Unpack);

        // Right -> Cancel
        dialog.handle_input(
            KeyEvent::new(KeyCode::Right, KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.active_field, ImportDialogField::Cancel);
    }

    #[test]
    fn test_import_context_dialog_render_with_warning() {
        let backend = TestBackend::new(80, 24);
        let mut terminal = Terminal::new(backend).expect("creating test terminal should succeed");

        let dialog = ImportContextDialog::new(ImportContextDialogParams {
            current_system: System::C64_NAME,
            current_origin: Addr(0x0801),
            suggested_entry: Some(Addr(0x080D)),
            suggested_system: None,
            entropy: Some(7.92),
            packer_name: Some("Exomizer 2.x"),
            suggested_import_profile: ImportProfile::Standard,
            cartridge_hint: None,
        });
        let app_state = AppState::new();
        let mut ui_state = UIState::new(Theme::default());

        let res = terminal.draw(|f| {
            let area = f.area();
            dialog.render(f, area, &app_state, &mut ui_state);
        });

        assert!(res.is_ok());

        // Verify that the warning line was rendered into the buffer with "[!]"
        let buffer = terminal.backend().buffer();
        let mut found_warning = false;
        for y in 0..24 {
            let line_str: String = (0..80)
                .map(|x| buffer.cell((x, y)).map_or(" ", |c| c.symbol()))
                .collect();
            if line_str.contains("[!] High Entropy (7.92). Packed with Exomizer 2.x.") {
                found_warning = true;
                // Verify the line has valid ASCII and consistent width
                assert!(!line_str.contains("⚠️"));
            }
        }
        assert!(
            found_warning,
            "Warning message with [!] must be rendered in buffer"
        );
    }

    #[test]
    fn import_dialog_confirm_after_apply_has_no_duplicate_start_label() {
        let mut app_state = AppState::new();
        let mut ui_state = UIState::new(Theme::default());
        let mut report = UnpackReport::new(
            ExitReason::WrittenCodeReached { pc: 0x080D },
            BoundSource::WriteDiff,
            BoundSource::WriteDiff,
            BoundSource::ExitPc,
        );
        report.find_depacker_instructions = 4;
        report.decompress_instructions = 8;
        let mut res = UnpackResult::new(vec![0xA9, 0x01, 0x60], 0x080D, 0x080F, 0x080D, report);
        res.dep_addr = 0x0334;
        res.instructions_executed = 12;

        app_state.apply_unpack_result(&res);

        let mut dialog = ImportContextDialog::new(ImportContextDialogParams {
            current_system: app_state.settings.system.as_str(),
            current_origin: Addr(res.start_addr),
            suggested_entry: Some(Addr(res.entry_point)),
            suggested_system: None,
            entropy: None,
            packer_name: None,
            suggested_import_profile: ImportProfile::Standard,
            cartridge_hint: None,
        });
        let outcome = dialog.handle_input(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(outcome, WidgetResult::Close);

        let start_labels: Vec<_> = app_state
            .labels
            .get(&app_state.addr_to_location_fallback(Addr(0x080D)))
            .expect("labels at $080D must exist")
            .iter()
            .filter(|l| l.name == "start" && l.kind == LabelKind::User)
            .collect();
        assert_eq!(start_labels.len(), 1);

        let set_label_cmds = app_state
            .undo_stack
            .active_commands()
            .iter()
            .filter(|cmd| {
                matches!(
                    cmd,
                    Command::SetLabel {
                        location,
                        new_label: Some(labels),
                        ..
                    } if *location == app_state.addr_to_location_fallback(Addr(0x080D))
                        && labels.iter().any(|l| l.name == "start")
                )
            })
            .count();
        assert_eq!(set_label_cmds, 1);
    }

    #[test]
    fn import_dialog_changed_entry_moves_label_and_code_marks() {
        let mut app_state = AppState::new();
        let mut ui_state = UIState::new(Theme::default());
        // 32-byte buffer starting at $0800:
        // $0810 (offset 0x10): NOP ($EA), RTS ($60)
        // $0820 (offset 0x20): LDA #$01 ($A9 $01), RTS ($60)
        let mut data = vec![0x00; 0x30];
        data[0x10] = 0xEA;
        data[0x11] = 0x60;
        data[0x20] = 0xA9;
        data[0x21] = 0x01;
        data[0x22] = 0x60;

        let mut report = UnpackReport::new(
            ExitReason::WrittenCodeReached { pc: 0x0810 },
            BoundSource::WriteDiff,
            BoundSource::WriteDiff,
            BoundSource::ExitPc,
        );
        report.find_depacker_instructions = 5;
        report.decompress_instructions = 15;
        let mut res = UnpackResult::new(data, 0x0800, 0x082F, 0x0810, report);
        res.dep_addr = 0x0334;
        res.instructions_executed = 20;

        app_state.apply_unpack_result(&res);
        assert_eq!(app_state.block_types[0x10], BlockType::Code);

        let mut dialog = ImportContextDialog::new(ImportContextDialogParams {
            current_system: app_state.settings.system.as_str(),
            current_origin: Addr(0x0800),
            suggested_entry: Some(Addr(0x0810)),
            suggested_system: None,
            entropy: None,
            packer_name: None,
            suggested_import_profile: ImportProfile::Standard,
            cartridge_hint: None,
        });
        dialog.start_input = "0820".to_string();
        let outcome = dialog.handle_input(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(outcome, WidgetResult::Close);

        // "start" label is now at $0820 and NOT at $0810
        assert!(
            !app_state
                .labels
                .get(&app_state.addr_to_location_fallback(Addr(0x0810)))
                .is_some_and(|v| v.iter().any(|l| l.name == "start")),
            "old entry $0810 must not retain 'start' label"
        );
        assert!(
            app_state
                .labels
                .get(&app_state.addr_to_location_fallback(Addr(0x0820)))
                .is_some_and(|v| v
                    .iter()
                    .any(|l| l.name == "start" && l.kind == LabelKind::User)),
            "new entry $0820 must have 'start' label"
        );

        // Code marks moved from $0810..=$0811 to $0820..=$0822
        assert_eq!(app_state.block_types[0x10], BlockType::Undefined);
        assert_eq!(app_state.block_types[0x11], BlockType::Undefined);
        assert_eq!(app_state.block_types[0x20], BlockType::Code);
        assert_eq!(app_state.block_types[0x21], BlockType::Code);
        assert_eq!(app_state.block_types[0x22], BlockType::Code);
    }

    #[test]
    fn test_import_context_dialog_confirm_populates_disassembly() {
        let mut app_state = AppState::new();
        app_state.settings.auto_analyze = false;
        let _ = app_state.load_binary(Addr(0x0801), vec![0xA9, 0x00, 0x60]);
        app_state.disassembly.clear();

        let mut ui_state = UIState::new(Theme::default());
        let mut dialog = ImportContextDialog::new(ImportContextDialogParams {
            current_system: System::C64_NAME,
            current_origin: Addr(0x0801),
            suggested_entry: Some(Addr(0x0801)),
            suggested_system: None,
            entropy: None,
            packer_name: None,
            suggested_import_profile: ImportProfile::Standard,
            cartridge_hint: None,
        });

        let res = dialog.handle_input(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(res, WidgetResult::Close);
        assert!(!app_state.disassembly.is_empty());
        assert_eq!(app_state.disassembly[0].address, Addr(0x0801));
    }

    #[test]
    fn test_import_context_space_in_hex_fields_does_not_submit() {
        let mut app_state = AppState::new();
        let mut ui_state = UIState::new(Theme::default());
        let mut dialog = ImportContextDialog::new(ImportContextDialogParams {
            current_system: System::C64_NAME,
            current_origin: Addr(0x0801),
            suggested_entry: Some(Addr(0x0801)),
            suggested_system: None,
            entropy: None,
            packer_name: None,
            suggested_import_profile: ImportProfile::Standard,
            cartridge_hint: None,
        });
        dialog.active_field = ImportDialogField::Origin;
        let res = dialog.handle_input(
            KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(res, WidgetResult::Handled);
    }

    #[test]
    fn test_import_context_rejects_origin_overflow() {
        let mut app_state = AppState::new();
        let _ = app_state.load_binary(Addr(0x0801), vec![0xEA; 16]);
        let mut ui_state = UIState::new(Theme::default());
        let mut dialog = ImportContextDialog::new(ImportContextDialogParams {
            current_system: System::C64_NAME,
            current_origin: Addr(0x0801),
            suggested_entry: Some(Addr(0x0801)),
            suggested_system: None,
            entropy: None,
            packer_name: None,
            suggested_import_profile: ImportProfile::Standard,
            cartridge_hint: None,
        });
        dialog.origin_input = "FFF8".to_string();
        let res = dialog.handle_input(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(res, WidgetResult::Handled);
        assert_eq!(
            ui_state.status_message.as_deref(),
            Some("Origin out of range: binary exceeds $FFFF")
        );
    }

    #[test]
    fn import_dialog_field_navigation_order_and_wrap() {
        let mut app_state = AppState::new();
        let mut ui_state = UIState::new(Theme::default());

        // 1. show_unpack = false
        let mut unpacked_dialog = ImportContextDialog::new(ImportContextDialogParams {
            current_system: System::C64_NAME,
            current_origin: Addr(0x0801),
            suggested_entry: Some(Addr(0x0801)),
            suggested_system: None,
            entropy: None,
            packer_name: None,
            suggested_import_profile: ImportProfile::Standard,
            cartridge_hint: None,
        });
        unpacked_dialog.active_field = ImportDialogField::System;
        let expected_no_unpack = [
            ImportDialogField::Format,
            ImportDialogField::Origin,
            ImportDialogField::EntryPoint,
            ImportDialogField::DisassembleCheckbox,
            ImportDialogField::Confirm,
            ImportDialogField::Cancel,
            ImportDialogField::System,
        ];
        for (step, expected) in expected_no_unpack.iter().enumerate() {
            unpacked_dialog.handle_input(
                KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
                &mut app_state,
                &mut ui_state,
            );
            assert_eq!(
                unpacked_dialog.active_field, *expected,
                "Tab step {step} without Unpack must match expected field"
            );
        }
        for (step, expected) in [
            ImportDialogField::Cancel,
            ImportDialogField::Confirm,
            ImportDialogField::DisassembleCheckbox,
            ImportDialogField::EntryPoint,
            ImportDialogField::Origin,
            ImportDialogField::Format,
            ImportDialogField::System,
        ]
        .iter()
        .enumerate()
        {
            unpacked_dialog.handle_input(
                KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT),
                &mut app_state,
                &mut ui_state,
            );
            assert_eq!(
                unpacked_dialog.active_field, *expected,
                "BackTab step {step} without Unpack must match expected field"
            );
        }

        // 2. show_unpack = true
        let mut packed_dialog = ImportContextDialog::new(ImportContextDialogParams {
            current_system: System::C64_NAME,
            current_origin: Addr(0x0801),
            suggested_entry: Some(Addr(0x0801)),
            suggested_system: None,
            entropy: Some(7.80),
            packer_name: Some("Exomizer 3.x"),
            suggested_import_profile: ImportProfile::Standard,
            cartridge_hint: None,
        });
        assert_eq!(packed_dialog.active_field, ImportDialogField::Unpack);

        // BackTab x2 from Unpack lands on DisassembleCheckbox (parity with unpack_apply_parity_test.rs).
        for _ in 0..2 {
            packed_dialog.handle_input(
                KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT),
                &mut app_state,
                &mut ui_state,
            );
        }
        assert_eq!(
            packed_dialog.active_field,
            ImportDialogField::DisassembleCheckbox,
            "BackTab x2 from Unpack must land on DisassembleCheckbox"
        );
        for _ in 0..2 {
            packed_dialog.handle_input(
                KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
                &mut app_state,
                &mut ui_state,
            );
        }
        assert_eq!(
            packed_dialog.active_field,
            ImportDialogField::Unpack,
            "Tab x2 from DisassembleCheckbox must return to Unpack"
        );

        packed_dialog.active_field = ImportDialogField::System;
        let expected_with_unpack = [
            ImportDialogField::Format,
            ImportDialogField::Origin,
            ImportDialogField::EntryPoint,
            ImportDialogField::DisassembleCheckbox,
            ImportDialogField::Confirm,
            ImportDialogField::Unpack,
            ImportDialogField::Cancel,
            ImportDialogField::System,
        ];
        for (step, expected) in expected_with_unpack.iter().enumerate() {
            packed_dialog.handle_input(
                KeyEvent::new(KeyCode::Down, KeyModifiers::NONE),
                &mut app_state,
                &mut ui_state,
            );
            assert_eq!(
                packed_dialog.active_field, *expected,
                "Down step {step} with Unpack must match expected field"
            );
        }
    }

    #[test]
    fn import_dialog_format_cycling_updates_fields_and_restores_baseline() {
        let mut app_state = AppState::new();
        let rom = make_ultimax_8k_rom(0xE200, 0xE100, 0xE300);
        app_state
            .load_binary(Addr(0x0000), rom)
            .expect("loading synthetic 8K Ultimax ROM at $0000 should succeed");
        let mut ui_state = UIState::new(Theme::default());

        let mut dialog = ImportContextDialog::new(ImportContextDialogParams {
            current_system: System::C64.as_str(),
            current_origin: Addr(0x0000),
            suggested_entry: Some(Addr(0x0000)),
            suggested_system: None,
            entropy: None,
            packer_name: None,
            suggested_import_profile: ImportProfile::Standard,
            cartridge_hint: None,
        });
        dialog.active_field = ImportDialogField::Format;

        // Standard -> C64GenericCbm80
        dialog.handle_input(
            KeyEvent::new(KeyCode::Right, KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.import_profile, ImportProfile::C64GenericCbm80);
        assert_eq!(dialog.selected_system(), Some(System::C64));
        assert_eq!(dialog.origin_input, "8000");
        assert_eq!(dialog.start_input, "8000");
        assert_eq!(
            dialog.cartridge_hint.as_deref(),
            Some("[!] No CBM80 signature at $8004")
        );

        // C64GenericCbm80 -> C64Ultimax
        dialog.handle_input(
            KeyEvent::new(KeyCode::Right, KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.import_profile, ImportProfile::C64Ultimax);
        assert_eq!(dialog.selected_system(), Some(System::C64));
        assert_eq!(dialog.origin_input, "E000");
        assert_eq!(dialog.start_input, "E100");
        assert_eq!(
            dialog.cartridge_hint.as_deref(),
            Some("Ultimax: RESET=$E100 (NMI=$E200, IRQ=$E300)")
        );

        // Left twice returns through C64GenericCbm80 to Standard and restores C64 baseline.
        dialog.handle_input(
            KeyEvent::new(KeyCode::Left, KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.import_profile, ImportProfile::C64GenericCbm80);
        dialog.handle_input(
            KeyEvent::new(KeyCode::Left, KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.import_profile, ImportProfile::Standard);
        assert_eq!(dialog.selected_system(), Some(System::C64));
        assert_eq!(dialog.origin_input, "0000");
        assert_eq!(dialog.start_input, "0000");
        assert_eq!(dialog.cartridge_hint, None);

        // Space and Enter cycle forward cleanly across all three C64 profiles.
        dialog.handle_input(
            KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.import_profile, ImportProfile::C64GenericCbm80);
        dialog.handle_input(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.import_profile, ImportProfile::C64Ultimax);
        dialog.handle_input(
            KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.import_profile, ImportProfile::Standard);
        assert_eq!(dialog.selected_system(), Some(System::C64));
    }

    #[test]
    fn import_dialog_format_cycling_non_c64_and_noop_systems() {
        let mut ui_state = UIState::new(Theme::default());

        // 1. VIC-20: 2-way cycle Standard <-> Vic20A0Cbm, preserving edited baseline on return.
        let mut vic_rom = vec![0xEA; 0x20];
        vic_rom[0..2].copy_from_slice(&0xA009_u16.to_le_bytes());
        vic_rom[2..4].copy_from_slice(&0xB48D_u16.to_le_bytes());
        vic_rom[4..9].copy_from_slice(b"\x41\x30\xC3\xC2\xCD");
        let mut vic_app = AppState::new();
        vic_app
            .load_binary(Addr(0x1201), vic_rom)
            .expect("loading VIC-20 test binary should succeed");

        let mut vic_dialog = ImportContextDialog::new(ImportContextDialogParams {
            current_system: System::Vic20.as_str(),
            current_origin: Addr(0x1201),
            suggested_entry: Some(Addr(0x1210)),
            suggested_system: None,
            entropy: None,
            packer_name: None,
            suggested_import_profile: ImportProfile::Standard,
            cartridge_hint: None,
        });
        vic_dialog.active_field = ImportDialogField::Format;
        vic_dialog.handle_input(
            KeyEvent::new(KeyCode::Right, KeyModifiers::NONE),
            &mut vic_app,
            &mut ui_state,
        );
        assert_eq!(vic_dialog.import_profile, ImportProfile::Vic20A0Cbm);
        assert_eq!(vic_dialog.selected_system(), Some(System::Vic20));
        assert_eq!(vic_dialog.origin_input, "A000");
        assert_eq!(vic_dialog.start_input, "A009");
        assert_eq!(
            vic_dialog.cartridge_hint.as_deref(),
            Some("A0CBM: Cold=$A009, Warm=$B48D")
        );

        vic_dialog.handle_input(
            KeyEvent::new(KeyCode::Right, KeyModifiers::NONE),
            &mut vic_app,
            &mut ui_state,
        );
        assert_eq!(vic_dialog.import_profile, ImportProfile::Standard);
        assert_eq!(vic_dialog.selected_system(), Some(System::Vic20));
        assert_eq!(vic_dialog.origin_input, "1201");
        assert_eq!(vic_dialog.start_input, "1210");
        assert_eq!(vic_dialog.cartridge_hint, None);

        // 2. C128: 2-way cycle Standard <-> C128FunctionRom, preserving $C000 baseline.
        let mut c128_rom = vec![0xEA; 0x40];
        c128_rom[0..3].copy_from_slice(&[0x4C, 0x0A, 0xC0]);
        c128_rom[3..6].copy_from_slice(&[0x60, 0xEA, 0xEA]);
        c128_rom[6] = 0x01;
        c128_rom[7..10].copy_from_slice(b"CBM");
        let mut c128_app = AppState::new();
        c128_app
            .load_binary(Addr(0xC000), c128_rom)
            .expect("loading C128 $C000 test binary should succeed");

        let mut c128_dialog = ImportContextDialog::new(ImportContextDialogParams {
            current_system: System::C128.as_str(),
            current_origin: Addr(0xC000),
            suggested_entry: Some(Addr(0xC000)),
            suggested_system: None,
            entropy: None,
            packer_name: None,
            suggested_import_profile: ImportProfile::Standard,
            cartridge_hint: None,
        });
        c128_dialog.active_field = ImportDialogField::Format;
        c128_dialog.handle_input(
            KeyEvent::new(KeyCode::Left, KeyModifiers::NONE),
            &mut c128_app,
            &mut ui_state,
        );
        assert_eq!(c128_dialog.import_profile, ImportProfile::C128FunctionRom);
        assert_eq!(c128_dialog.selected_system(), Some(System::C128));
        assert_eq!(c128_dialog.origin_input, "C000");
        assert_eq!(c128_dialog.start_input, "C000");
        assert_eq!(
            c128_dialog.cartridge_hint.as_deref(),
            Some("C128 CBM: Entry=$C000 (JMP $C00A)")
        );

        c128_dialog.handle_input(
            KeyEvent::new(KeyCode::Right, KeyModifiers::NONE),
            &mut c128_app,
            &mut ui_state,
        );
        assert_eq!(c128_dialog.import_profile, ImportProfile::Standard);
        assert_eq!(c128_dialog.origin_input, "C000");
        assert_eq!(c128_dialog.start_input, "C000");
        assert_eq!(c128_dialog.cartridge_hint, None);

        // 3. Plus/4: 2-way cycle Standard <-> Plus4Cartridge.
        let mut plus4_rom = vec![0xEA; 0x40];
        plus4_rom[0..3].copy_from_slice(&[0x4C, 0x0A, 0x80]);
        plus4_rom[3..6].copy_from_slice(&[0x4C, 0x20, 0x80]);
        plus4_rom[6] = 0x02;
        plus4_rom[7..10].copy_from_slice(b"CBM");
        let mut plus4_app = AppState::new();
        plus4_app
            .load_binary(Addr(0x1001), plus4_rom)
            .expect("loading Plus/4 test binary should succeed");

        let mut plus4_dialog = ImportContextDialog::new(ImportContextDialogParams {
            current_system: System::Plus4.as_str(),
            current_origin: Addr(0x1001),
            suggested_entry: Some(Addr(0x1001)),
            suggested_system: None,
            entropy: None,
            packer_name: None,
            suggested_import_profile: ImportProfile::Standard,
            cartridge_hint: None,
        });
        plus4_dialog.active_field = ImportDialogField::Format;
        plus4_dialog.handle_input(
            KeyEvent::new(KeyCode::Right, KeyModifiers::NONE),
            &mut plus4_app,
            &mut ui_state,
        );
        assert_eq!(plus4_dialog.import_profile, ImportProfile::Plus4Cartridge);
        assert_eq!(plus4_dialog.selected_system(), Some(System::Plus4));
        assert_eq!(plus4_dialog.origin_input, "8000");
        assert_eq!(plus4_dialog.start_input, "8000");
        assert_eq!(
            plus4_dialog.cartridge_hint.as_deref(),
            Some("Plus/4 CBM: Entry=$8000 (JMP $800A)")
        );

        plus4_dialog.handle_input(
            KeyEvent::new(KeyCode::Left, KeyModifiers::NONE),
            &mut plus4_app,
            &mut ui_state,
        );
        assert_eq!(plus4_dialog.import_profile, ImportProfile::Standard);
        assert_eq!(plus4_dialog.origin_input, "1001");
        assert_eq!(plus4_dialog.start_input, "1001");

        // 4. Pet40 & C1541: 1-way Standard only, no-op preserving user-edited fields and baselines.
        for system_name in ["Commodore PET 4.0", System::C1541.as_str()] {
            let mut app_state = AppState::new();
            app_state
                .load_binary(Addr(0x0401), vec![0xEA; 0x20])
                .expect("loading non-cartridge test binary should succeed");
            let mut dialog = ImportContextDialog::new(ImportContextDialogParams {
                current_system: system_name,
                current_origin: Addr(0x0401),
                suggested_entry: Some(Addr(0x0410)),
                suggested_system: None,
                entropy: None,
                packer_name: None,
                suggested_import_profile: ImportProfile::Standard,
                cartridge_hint: None,
            });
            dialog.origin_input = "9000".to_string();
            dialog.start_input = "9004".to_string();
            dialog.active_field = ImportDialogField::Format;

            for key in [
                KeyCode::Right,
                KeyCode::Left,
                KeyCode::Char(' '),
                KeyCode::Enter,
            ] {
                dialog.handle_input(
                    KeyEvent::new(key, KeyModifiers::NONE),
                    &mut app_state,
                    &mut ui_state,
                );
                assert_eq!(
                    dialog.import_profile,
                    ImportProfile::Standard,
                    "{system_name} must remain Standard on {key:?}"
                );
                assert_eq!(
                    dialog.origin_input, "9000",
                    "{system_name} must preserve edited origin_input on {key:?}"
                );
                assert_eq!(
                    dialog.start_input, "9004",
                    "{system_name} must preserve edited start_input on {key:?}"
                );
                assert_eq!(dialog.baseline_origin, Addr(0x0401));
                assert_eq!(dialog.baseline_entry, Addr(0x0410));
            }
        }
    }

    #[test]
    fn import_dialog_sync_profile_with_selected_system_restores_baseline_addresses() {
        let mut app_state = AppState::new();
        let rom = make_ultimax_8k_rom(0xE200, 0xE100, 0xE300);
        app_state
            .load_binary(Addr(0x0801), rom)
            .expect("loading test binary at $0801 should succeed");
        let mut ui_state = UIState::new(Theme::default());

        let mut dialog = ImportContextDialog::new(ImportContextDialogParams {
            current_system: System::C64.as_str(),
            current_origin: Addr(0x0801),
            suggested_entry: Some(Addr(0x0810)),
            suggested_system: None,
            entropy: None,
            packer_name: None,
            suggested_import_profile: ImportProfile::Standard,
            cartridge_hint: None,
        });

        // Switch Format to C64Ultimax ($E000 / $E100), keeping baseline ($0801 / $0810).
        dialog.active_field = ImportDialogField::Format;
        dialog.handle_input(
            KeyEvent::new(KeyCode::Left, KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.import_profile, ImportProfile::C64Ultimax);
        assert_eq!(dialog.origin_input, "E000");
        assert_eq!(dialog.start_input, "E100");
        assert!(dialog.cartridge_hint.is_some());

        // Switching System to an incompatible machine (PET 4.0) via Left/Right must reset
        // profile to Standard, clear cartridge_hint, AND restore baseline origin/entry.
        let pet_idx = dialog
            .systems
            .iter()
            .position(|s| s == "Commodore PET 4.0")
            .expect("Commodore PET 4.0 must be in available systems");
        let c64_idx = dialog.selected_system_idx;
        let steps_to_pet = (pet_idx + dialog.systems.len() - c64_idx) % dialog.systems.len();
        assert!(steps_to_pet > 0);
        dialog.active_field = ImportDialogField::System;
        for _ in 0..steps_to_pet {
            dialog.handle_input(
                KeyEvent::new(KeyCode::Right, KeyModifiers::NONE),
                &mut app_state,
                &mut ui_state,
            );
        }

        assert_eq!(dialog.selected_system(), Some(System::Pet40));
        assert_eq!(dialog.import_profile, ImportProfile::Standard);
        assert_eq!(dialog.cartridge_hint, None);
        assert_eq!(dialog.origin_input, "0801");
        assert_eq!(dialog.start_input, "0810");

        // User edits while on Standard must NOT be clobbered when switching to another system.
        dialog.origin_input = "1234".to_string();
        dialog.start_input = "5678".to_string();
        dialog.handle_input(
            KeyEvent::new(KeyCode::Right, KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.import_profile, ImportProfile::Standard);
        assert_eq!(dialog.origin_input, "1234");
        assert_eq!(dialog.start_input, "5678");
    }

    #[test]
    fn import_dialog_cartridge_hint_does_not_reveal_unpack_button() {
        let dialog = ImportContextDialog::new(ImportContextDialogParams {
            current_system: System::C64_NAME,
            current_origin: Addr(0x8000),
            suggested_entry: Some(Addr(0x8906)),
            suggested_system: Some(&System::C64),
            entropy: None,
            packer_name: None,
            suggested_import_profile: ImportProfile::C64GenericCbm80,
            cartridge_hint: Some("CBM80: Cold=$8906, Warm=$8906"),
        });
        let app_state = AppState::new();
        let mut ui_state = UIState::new(Theme::default());
        assert!(!dialog.show_unpack(&app_state));

        let backend = TestBackend::new(80, 24);
        let mut terminal = Terminal::new(backend).expect("creating test terminal should succeed");
        terminal
            .draw(|f| dialog.render(f, f.area(), &app_state, &mut ui_state))
            .expect("rendering ImportContextDialog with cartridge hint should succeed");

        let text = render_buffer_text(&terminal);
        assert!(text.contains("Format: < C64 Generic (CBM80) >"));
        assert!(text.contains("< Confirm >"));
        assert!(text.contains("< Cancel >"));
        assert!(text.contains("[i] CBM80: Cold=$8906, Warm=$8906"));
        assert!(!text.contains("< Unpack >"));
        assert!(!text.contains("< Disassemble >"));
    }

    #[test]
    fn import_dialog_warn_msg_takes_precedence_over_cartridge_hint() {
        let dialog = ImportContextDialog::new(ImportContextDialogParams {
            current_system: System::C64_NAME,
            current_origin: Addr(0x8000),
            suggested_entry: Some(Addr(0x8906)),
            suggested_system: Some(&System::C64),
            entropy: Some(7.92),
            packer_name: Some("Exomizer 2.x"),
            suggested_import_profile: ImportProfile::C64GenericCbm80,
            cartridge_hint: Some("CBM80: Cold=$8906, Warm=$8906"),
        });
        let app_state = AppState::new();
        let mut ui_state = UIState::new(Theme::default());
        assert!(dialog.show_unpack(&app_state));

        let backend = TestBackend::new(80, 24);
        let mut terminal = Terminal::new(backend).expect("creating test terminal should succeed");
        terminal
            .draw(|f| dialog.render(f, f.area(), &app_state, &mut ui_state))
            .expect("rendering ImportContextDialog with warning and hint should succeed");

        let text = render_buffer_text(&terminal);
        assert!(text.contains("< Unpack >"));
        assert!(text.contains("[!] High Entropy (7.92). Packed with Exomizer 2.x."));
        assert!(!text.contains("[i] CBM80: Cold=$8906, Warm=$8906"));
    }

    #[test]
    fn import_dialog_cursor_positions_match_shifted_layout() {
        let app_state = AppState::new();
        let mut ui_state = UIState::new(Theme::default());
        let outer = Rect::new(0, 0, 80, 24);

        for (has_footer, cartridge_hint, min_height) in [
            (false, None, 13_u16),
            (true, Some("CBM80: Cold=$8906, Warm=$8906"), 14_u16),
        ] {
            let expected_dialog_area = utils::centered_rect_adaptive(60, 56, 0, min_height, outer);
            let inner_x = expected_dialog_area.x + 1;
            let inner_y = expected_dialog_area.y + 1;

            let mut dialog = ImportContextDialog::new(ImportContextDialogParams {
                current_system: System::C64_NAME,
                current_origin: Addr(0x8000),
                suggested_entry: Some(Addr(0x8906)),
                suggested_system: Some(&System::C64),
                entropy: None,
                packer_name: None,
                suggested_import_profile: if has_footer {
                    ImportProfile::C64GenericCbm80
                } else {
                    ImportProfile::Standard
                },
                cartridge_hint,
            });

            dialog.active_field = ImportDialogField::Origin;
            let mut terminal = Terminal::new(TestBackend::new(80, 24))
                .expect("creating test terminal should succeed");
            terminal
                .draw(|f| dialog.render(f, f.area(), &app_state, &mut ui_state))
                .expect("drawing Origin focus must succeed");
            let origin_pos = terminal
                .backend_mut()
                .get_cursor_position()
                .expect("reading Origin cursor position should succeed");
            assert_eq!(
                origin_pos,
                Position::new(inner_x + 17 + 4, inner_y + 4),
                "Origin cursor position mismatch (has_footer={has_footer})"
            );

            dialog.active_field = ImportDialogField::EntryPoint;
            terminal
                .draw(|f| dialog.render(f, f.area(), &app_state, &mut ui_state))
                .expect("drawing EntryPoint focus must succeed");
            let entry_pos = terminal
                .backend_mut()
                .get_cursor_position()
                .expect("reading EntryPoint cursor position should succeed");
            assert_eq!(
                entry_pos,
                Position::new(inner_x + 22 + 4, inner_y + 5),
                "EntryPoint cursor position mismatch (has_footer={has_footer})"
            );
        }
    }

    #[test]
    fn import_dialog_confirm_applies_selected_cartridge_profile() {
        let mut app_state = AppState::new();
        app_state.system_config.default_is_unexplored = true;
        let rom = make_ultimax_8k_rom(0xE200, 0xE100, 0xE300);
        app_state
            .load_binary(Addr(0x0000), rom)
            .expect("loading synthetic 8K Ultimax ROM should succeed");
        let mut ui_state = UIState::new(Theme::default());

        let mut dialog = ImportContextDialog::new(ImportContextDialogParams {
            current_system: System::C64_NAME,
            current_origin: Addr(0x0000),
            suggested_entry: Some(Addr(0x0000)),
            suggested_system: None,
            entropy: None,
            packer_name: None,
            suggested_import_profile: ImportProfile::Standard,
            cartridge_hint: None,
        });

        // Switch Format to C64Ultimax via Left once (Standard -> C64Ultimax).
        dialog.active_field = ImportDialogField::Format;
        dialog.handle_input(
            KeyEvent::new(KeyCode::Left, KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.import_profile, ImportProfile::C64Ultimax);

        // Confirm.
        dialog.active_field = ImportDialogField::Confirm;
        let outcome = dialog.handle_input(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(outcome, WidgetResult::Close);
        assert_eq!(app_state.import_profile, ImportProfile::C64Ultimax);
        assert_eq!(app_state.origin(), Addr(0xE000));
        assert_eq!(app_state.entry_point, Some(Addr(0xE100)));
        assert_eq!(
            app_state.block_types[0x1FFA..0x2000],
            [BlockType::Address; 6]
        );
        assert!(
            app_state
                .labels
                .get(&app_state.addr_to_location_fallback(Addr(0xE100)))
                .is_some_and(|v| v.iter().any(|l| l.name == "start"))
        );
    }

    #[test]
    fn import_dialog_preserves_c16_across_confirm_and_clears_when_switching_system() {
        let mut app_state = AppState::new();
        app_state.system_config.default_is_unexplored = true;
        let mut c16_rom = vec![0xEA_u8; 0x40];
        c16_rom[0..3].copy_from_slice(&[0x4C, 0x0A, 0x80]);
        c16_rom[3..6].copy_from_slice(&[0x60, 0xEA, 0xEA]);
        c16_rom[6] = 0x02;
        c16_rom[7..10].copy_from_slice(b"CBM");
        app_state
            .load_binary(Addr(0x8000), c16_rom)
            .expect("loading C16 CBM ROM should succeed");
        app_state.apply_import_context_with_profile(
            System::C16,
            Addr(0x8000),
            Addr(0x8000),
            EntryAnalysisMode::AnalyzeAndLabel,
            ImportProfile::Plus4Cartridge,
        );
        let mut ui_state = UIState::new(Theme::default());

        let mut dialog = ImportContextDialog::new(ImportContextDialogParams {
            current_system: app_state.settings.system.as_str(),
            current_origin: app_state.origin(),
            suggested_entry: app_state.entry_point,
            suggested_system: None,
            entropy: None,
            packer_name: None,
            suggested_import_profile: ImportProfile::Plus4Cartridge,
            cartridge_hint: Some("Plus/4 CBM: Entry=$8000 (JMP $800A)"),
        });
        assert_eq!(dialog.selected_system(), Some(System::C16));

        // Cycling Format Standard <-> Plus4Cartridge must keep System::C16 intact.
        dialog.active_field = ImportDialogField::Format;
        dialog.handle_input(
            KeyEvent::new(KeyCode::Left, KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.import_profile, ImportProfile::Standard);
        assert_eq!(dialog.selected_system(), Some(System::C16));
        dialog.handle_input(
            KeyEvent::new(KeyCode::Right, KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.import_profile, ImportProfile::Plus4Cartridge);
        assert_eq!(dialog.selected_system(), Some(System::C16));

        // Confirming preserves System::C16 in AppState.
        dialog.active_field = ImportDialogField::Confirm;
        assert_eq!(
            dialog.handle_input(
                KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
                &mut app_state,
                &mut ui_state,
            ),
            WidgetResult::Close
        );
        assert_eq!(app_state.settings.system, System::C16);

        // Explicitly switching System away from Plus4 and back switches to System::Plus4.
        let mut switched_dialog = ImportContextDialog::new(ImportContextDialogParams {
            current_system: System::C16_NAME,
            current_origin: Addr(0x8000),
            suggested_entry: Some(Addr(0x8000)),
            suggested_system: None,
            entropy: None,
            packer_name: None,
            suggested_import_profile: ImportProfile::Plus4Cartridge,
            cartridge_hint: None,
        });
        switched_dialog.active_field = ImportDialogField::System;
        switched_dialog.handle_input(
            KeyEvent::new(KeyCode::Right, KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        switched_dialog.handle_input(
            KeyEvent::new(KeyCode::Left, KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(switched_dialog.selected_system(), Some(System::Plus4));
    }

    #[test]
    fn test_import_context_dialog_mouse_interactions() {
        use crossterm::event::KeyModifiers;

        let click = |col: u16, row: u16| MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: col,
            row,
            modifiers: KeyModifiers::NONE,
        };

        let mut app_state = AppState::new();
        app_state
            .load_binary(Addr(0x0801), vec![0xEA; 16])
            .expect("load fixture");
        let mut ui_state = UIState::new(Theme::default());

        let mut dialog = ImportContextDialog::new(ImportContextDialogParams {
            current_system: System::C64_NAME,
            current_origin: Addr(0x0801),
            suggested_entry: Some(Addr(0x0801)),
            suggested_system: None,
            entropy: Some(7.80),
            packer_name: Some("Exomizer 3.x"),
            suggested_import_profile: ImportProfile::Standard,
            cartridge_hint: None,
        });

        let mut terminal = Terminal::new(TestBackend::new(80, 24)).expect("create test terminal");
        terminal
            .draw(|f| dialog.render(f, f.area(), &app_state, &mut ui_state))
            .expect("draw ImportContextDialog");

        // System '>' cycles forward and '<' cycles back.
        let initial_sys = dialog.selected_system_idx;
        let sys_inc = dialog.system_inc_area.get();
        dialog.handle_mouse(click(sys_inc.x, sys_inc.y), &mut app_state, &mut ui_state);
        assert_ne!(dialog.selected_system_idx, initial_sys);
        let sys_dec = dialog.system_dec_area.get();
        dialog.handle_mouse(click(sys_dec.x, sys_dec.y), &mut app_state, &mut ui_state);
        assert_eq!(dialog.selected_system_idx, initial_sys);

        // Clicking System row opens popup; clicking outside popup closes popup only.
        let sys_row = dialog.system_area.get();
        dialog.handle_mouse(click(sys_row.x, sys_row.y), &mut app_state, &mut ui_state);
        assert!(dialog.is_selecting_system);
        terminal
            .draw(|f| dialog.render(f, f.area(), &app_state, &mut ui_state))
            .expect("draw system popup");
        assert_eq!(
            dialog.handle_mouse(click(0, 0), &mut app_state, &mut ui_state),
            WidgetResult::Handled
        );
        assert!(!dialog.is_selecting_system);

        // Re-open popup and click the 2nd visible system.
        dialog.handle_mouse(click(sys_row.x, sys_row.y), &mut app_state, &mut ui_state);
        terminal
            .draw(|f| dialog.render(f, f.area(), &app_state, &mut ui_state))
            .expect("re-draw system popup");
        let popup = dialog.popup_area.get();
        let expected_sys = dialog.popup_offset.get() + 1;
        dialog.handle_mouse(
            click(popup.x + 1, popup.y + 2),
            &mut app_state,
            &mut ui_state,
        );
        assert!(!dialog.is_selecting_system);
        assert_eq!(dialog.selected_system_idx, expected_sys);

        // Reset back to C64 and test Format, Origin, Entry, Checkbox, Unpack, Confirm, Cancel.
        dialog.selected_system_idx = initial_sys;
        dialog.sync_profile_with_selected_system();
        terminal
            .draw(|f| dialog.render(f, f.area(), &app_state, &mut ui_state))
            .expect("re-draw C64 ImportContextDialog");

        let fmt_row = dialog.format_area.get();
        dialog.handle_mouse(click(fmt_row.x, fmt_row.y), &mut app_state, &mut ui_state);
        assert_ne!(dialog.import_profile, ImportProfile::Standard);
        let fmt_dec = dialog.format_dec_area.get();
        dialog.handle_mouse(click(fmt_dec.x, fmt_dec.y), &mut app_state, &mut ui_state);
        assert_eq!(dialog.import_profile, ImportProfile::Standard);

        let origin_row = dialog.origin_area.get();
        dialog.handle_mouse(
            click(origin_row.x, origin_row.y),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.active_field, ImportDialogField::Origin);

        let entry_row = dialog.entry_area.get();
        dialog.handle_mouse(
            click(entry_row.x, entry_row.y),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.active_field, ImportDialogField::EntryPoint);

        let checkbox_row = dialog.checkbox_area.get();
        dialog.handle_mouse(
            click(checkbox_row.x, checkbox_row.y),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.entry_mode, EntryAnalysisMode::SkipEntryAnalysis);

        let unpack_btn = dialog.unpack_btn_area.get();
        assert_eq!(
            dialog.handle_mouse(
                click(unpack_btn.x, unpack_btn.y),
                &mut app_state,
                &mut ui_state
            ),
            WidgetResult::Action(AppAction::UnpackBinary)
        );

        let cancel_btn = dialog.cancel_btn_area.get();
        assert_eq!(
            dialog.handle_mouse(
                click(cancel_btn.x, cancel_btn.y),
                &mut app_state,
                &mut ui_state
            ),
            WidgetResult::Close
        );

        let confirm_btn = dialog.confirm_btn_area.get();
        assert_eq!(
            dialog.handle_mouse(
                click(confirm_btn.x, confirm_btn.y),
                &mut app_state,
                &mut ui_state
            ),
            WidgetResult::Close
        );

        assert_eq!(
            dialog.handle_mouse(click(0, 0), &mut app_state, &mut ui_state),
            WidgetResult::Close
        );

        // Clicking [x] on the System popup closes only the popup.
        dialog.handle_mouse(click(sys_row.x, sys_row.y), &mut app_state, &mut ui_state);
        assert!(dialog.is_selecting_system);
        terminal
            .draw(|f| dialog.render(f, f.area(), &app_state, &mut ui_state))
            .expect("draw system popup for [x] close");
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
        assert!(!dialog.is_selecting_system);
        assert_eq!(dialog.handle_close_click(), WidgetResult::Close);

        // When show_unpack == false, unpack_btn_area is empty and Confirm/Cancel work.
        let mut no_unpack = ImportContextDialog::new(ImportContextDialogParams {
            current_system: System::C64_NAME,
            current_origin: Addr(0x0801),
            suggested_entry: Some(Addr(0x0801)),
            suggested_system: None,
            entropy: None,
            packer_name: None,
            suggested_import_profile: ImportProfile::Standard,
            cartridge_hint: None,
        });
        terminal
            .draw(|f| no_unpack.render(f, f.area(), &app_state, &mut ui_state))
            .expect("draw non-packed ImportContextDialog");
        assert_eq!(no_unpack.unpack_btn_area.get(), Rect::default());
        let cancel_no_unpack = no_unpack.cancel_btn_area.get();
        assert_eq!(
            no_unpack.handle_mouse(
                click(cancel_no_unpack.x, cancel_no_unpack.y),
                &mut app_state,
                &mut ui_state
            ),
            WidgetResult::Close
        );
    }
}
