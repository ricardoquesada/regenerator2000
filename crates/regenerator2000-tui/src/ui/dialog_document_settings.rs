//! Modal dialog for editing per-project [`DocumentSettings`] and toggling system features.

use crate::assets::{self, SystemConfig};
use crate::state::{Addr, AppState, Assembler, AssetReload, DocumentSettings, Reanalysis, System};
use crate::theme::Theme;
use crate::ui::view_disassembly::DisassemblyView;
use crate::ui::widget::{self, Widget, WidgetResult};
use crate::ui_state::UIState;
use crate::utils;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::Span;
use ratatui::widgets::{Clear, List, ListItem, ListState, Paragraph};
use ratatui_textarea::{CursorMove, TextArea};
use std::cell::{Cell, Ref, RefCell};
use std::sync::OnceLock;

/// Inclusive bounds for an integer [`DocumentSettings`] value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NumericBounds {
    /// Minimum allowed value.
    pub min: usize,
    /// Maximum allowed value.
    pub max: usize,
}

/// Active inline numeric input buffer in [`DocumentSettingsDialog`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditingNumber {
    /// Numeric setting currently being edited.
    pub setting: NumericSetting,
    /// Uncommitted ASCII digit string typed by the user.
    pub input: String,
}

/// Numeric document settings that support inline text editing and `Left`/`Right` stepping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NumericSetting {
    /// Maximum cross-references rendered per address.
    MaxXrefCount,
    /// Maximum arrow columns shown in the disassembly gutter.
    MaxArrowColumns,
    /// Character limit per PETSCII/screencode string line.
    TextCharLimit,
    /// Number of addresses/words emitted per data directive line.
    AddressesPerLine,
    /// Number of bytes emitted per `.byte` directive line.
    BytesPerLine,
    /// Minimum repeated-byte run length eligible for fill directives (`0` = off).
    FillRunThreshold,
}

impl NumericSetting {
    /// Display label shown in the row and in the inline edit popup title.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::MaxXrefCount => "Max X-Refs",
            Self::MaxArrowColumns => "Arrow Columns",
            Self::TextCharLimit => "Text Line Limit",
            Self::AddressesPerLine => "Words/Addrs per line",
            Self::BytesPerLine => "Bytes per line",
            Self::FillRunThreshold => "Fill run threshold",
        }
    }

    /// Inclusive bounds allowed for this setting.
    #[must_use]
    pub const fn bounds(self) -> NumericBounds {
        match self {
            Self::MaxXrefCount => NumericBounds { min: 0, max: 40 },
            Self::MaxArrowColumns => NumericBounds { min: 1, max: 10 },
            Self::TextCharLimit => NumericBounds { min: 1, max: 80 },
            Self::AddressesPerLine => NumericBounds { min: 1, max: 8 },
            Self::BytesPerLine => NumericBounds { min: 1, max: 40 },
            Self::FillRunThreshold => NumericBounds { min: 0, max: 64 },
        }
    }

    /// Reads the current value of this setting from [`DocumentSettings`].
    #[must_use]
    pub const fn get(self, settings: &DocumentSettings) -> usize {
        match self {
            Self::MaxXrefCount => settings.max_xref_count,
            Self::MaxArrowColumns => settings.max_arrow_columns,
            Self::TextCharLimit => settings.text_char_limit,
            Self::AddressesPerLine => settings.addresses_per_line,
            Self::BytesPerLine => settings.bytes_per_line,
            Self::FillRunThreshold => settings.fill_run_threshold,
        }
    }

    const fn field_mut(self, settings: &mut DocumentSettings) -> &mut usize {
        match self {
            Self::MaxXrefCount => &mut settings.max_xref_count,
            Self::MaxArrowColumns => &mut settings.max_arrow_columns,
            Self::TextCharLimit => &mut settings.text_char_limit,
            Self::AddressesPerLine => &mut settings.addresses_per_line,
            Self::BytesPerLine => &mut settings.bytes_per_line,
            Self::FillRunThreshold => &mut settings.fill_run_threshold,
        }
    }

    /// Writes `val` to the corresponding field in [`DocumentSettings`].
    pub fn set(self, settings: &mut DocumentSettings, val: usize) {
        *self.field_mut(settings) = val;
    }

    /// Formats the current value for display when not actively being edited.
    #[must_use]
    pub fn display_value(self, settings: &DocumentSettings) -> String {
        let val = self.get(settings);
        if matches!(self, Self::FillRunThreshold) && val == 0 {
            "off".to_string()
        } else {
            val.to_string()
        }
    }

    /// Adjusts the setting by `delta` within [`Self::bounds`], returning `true` if the value changed.
    pub fn step(self, settings: &mut DocumentSettings, delta: isize) -> bool {
        let bounds = self.bounds();
        let field = self.field_mut(settings);
        let current = *field;
        let next = if delta < 0 {
            current.saturating_sub(delta.unsigned_abs())
        } else {
            current.saturating_add(delta.cast_unsigned())
        }
        .clamp(bounds.min, bounds.max);

        if next == current {
            return false;
        }
        *field = next;
        true
    }
}

/// Boolean checkbox settings in [`DocumentSettingsDialog`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BoolSetting {
    AllLabels,
    PreserveLongBytes,
    BrkSingleByte,
    PatchBrk,
    UseIllegalOpcodes,
    AutoAnalyze,
    ExcludeWellKnownLabels,
    ShowSystemComments,
}

impl BoolSetting {
    #[must_use]
    const fn label(self) -> &'static str {
        match self {
            Self::AllLabels => "Display External Labels at top",
            Self::PreserveLongBytes => "Preserve long bytes (@w, +2, .abs, etc)",
            Self::BrkSingleByte => "BRK single byte",
            Self::PatchBrk => "Patch BRK",
            Self::UseIllegalOpcodes => "Use Illegal Opcodes",
            Self::AutoAnalyze => "Auto-generate Labels & Cross-refs",
            Self::ExcludeWellKnownLabels => "Exclude well-known addresses from auto-labels",
            Self::ShowSystemComments => "Show system comments",
        }
    }

    #[must_use]
    const fn get(self, settings: &DocumentSettings) -> bool {
        match self {
            Self::AllLabels => settings.all_labels,
            Self::PreserveLongBytes => settings.preserve_long_bytes,
            Self::BrkSingleByte => settings.brk_single_byte,
            Self::PatchBrk => settings.patch_brk,
            Self::UseIllegalOpcodes => settings.use_illegal_opcodes,
            Self::AutoAnalyze => settings.auto_analyze,
            Self::ExcludeWellKnownLabels => settings.exclude_well_known_labels,
            Self::ShowSystemComments => settings.show_system_comments,
        }
    }

    const fn field_mut(self, settings: &mut DocumentSettings) -> &mut bool {
        match self {
            Self::AllLabels => &mut settings.all_labels,
            Self::PreserveLongBytes => &mut settings.preserve_long_bytes,
            Self::BrkSingleByte => &mut settings.brk_single_byte,
            Self::PatchBrk => &mut settings.patch_brk,
            Self::UseIllegalOpcodes => &mut settings.use_illegal_opcodes,
            Self::AutoAnalyze => &mut settings.auto_analyze,
            Self::ExcludeWellKnownLabels => &mut settings.exclude_well_known_labels,
            Self::ShowSystemComments => &mut settings.show_system_comments,
        }
    }

    #[must_use]
    fn is_disabled(self, settings: &DocumentSettings) -> bool {
        matches!(self, Self::PatchBrk)
            && (settings.brk_single_byte
                || matches!(settings.assembler, Assembler::Kick | Assembler::Ca65))
    }

    fn toggle(self, app_state: &mut AppState, ui_state: &mut UIState) {
        if self.is_disabled(&app_state.settings) {
            return;
        }
        let field = self.field_mut(&mut app_state.settings);
        *field = !*field;

        match self {
            Self::AllLabels | Self::PreserveLongBytes => {
                DocumentSettingsDialog::sync_disassembly(
                    app_state,
                    ui_state,
                    AssetReload::Keep,
                    Reanalysis::Skip,
                );
            }
            Self::BrkSingleByte => {
                if app_state.settings.brk_single_byte {
                    app_state.settings.patch_brk = false;
                } else if matches!(
                    app_state.settings.assembler,
                    Assembler::Kick | Assembler::Ca65
                ) {
                    app_state.settings.patch_brk = true;
                }
                DocumentSettingsDialog::sync_disassembly(
                    app_state,
                    ui_state,
                    AssetReload::Keep,
                    Reanalysis::Run,
                );
            }
            Self::PatchBrk | Self::UseIllegalOpcodes => {
                DocumentSettingsDialog::sync_disassembly(
                    app_state,
                    ui_state,
                    AssetReload::Keep,
                    Reanalysis::Run,
                );
            }
            Self::AutoAnalyze => {
                if app_state.settings.auto_analyze {
                    DocumentSettingsDialog::sync_disassembly(
                        app_state,
                        ui_state,
                        AssetReload::Keep,
                        Reanalysis::Run,
                    );
                } else {
                    DocumentSettingsDialog::clear_auto_analysis(app_state, ui_state);
                }
            }
            Self::ExcludeWellKnownLabels => {
                DocumentSettingsDialog::sync_disassembly(
                    app_state,
                    ui_state,
                    AssetReload::Reload,
                    Reanalysis::Run,
                );
            }
            Self::ShowSystemComments => {
                DocumentSettingsDialog::sync_disassembly(
                    app_state,
                    ui_state,
                    AssetReload::Reload,
                    Reanalysis::Skip,
                );
            }
        }
    }
}

/// Table-driven descriptor for a single interactive row in [`DocumentSettingsDialog`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RowDescriptor {
    Checkbox(BoolSetting),
    Description,
    Numeric(NumericSetting),
    Assembler,
    System,
    SystemFeature(usize),
}

impl RowDescriptor {
    /// Number of vertical terminal rows consumed by this descriptor (including any section header).
    #[must_use]
    const fn visual_height(self) -> u16 {
        match self {
            Self::Description | Self::SystemFeature(0) => 2,
            Self::Checkbox(_)
            | Self::Numeric(_)
            | Self::Assembler
            | Self::System
            | Self::SystemFeature(_) => 1,
        }
    }
}

/// Static table of the 15 fixed setting rows preceding any platform-specific [`SystemConfig`] rows.
const FIXED_ROWS: &[RowDescriptor] = &[
    RowDescriptor::Checkbox(BoolSetting::AllLabels),
    RowDescriptor::Checkbox(BoolSetting::PreserveLongBytes),
    RowDescriptor::Checkbox(BoolSetting::BrkSingleByte),
    RowDescriptor::Checkbox(BoolSetting::PatchBrk),
    RowDescriptor::Checkbox(BoolSetting::UseIllegalOpcodes),
    RowDescriptor::Checkbox(BoolSetting::AutoAnalyze),
    RowDescriptor::Description,
    RowDescriptor::Numeric(NumericSetting::MaxXrefCount),
    RowDescriptor::Numeric(NumericSetting::MaxArrowColumns),
    RowDescriptor::Numeric(NumericSetting::TextCharLimit),
    RowDescriptor::Numeric(NumericSetting::AddressesPerLine),
    RowDescriptor::Numeric(NumericSetting::BytesPerLine),
    RowDescriptor::Numeric(NumericSetting::FillRunThreshold),
    RowDescriptor::Assembler,
    RowDescriptor::System,
];

const SYSTEM_ROW_INDEX: usize = FIXED_ROWS.len() - 1;

/// Virtual vertical span of one [`RowDescriptor`] inside the dialog content area.
#[derive(Debug, Clone, Copy)]
struct RowSpan {
    y_start: u16,
    height: u16,
}

/// Computed vertical row positions and total height for [`DocumentSettingsDialog`].
struct RowLayout {
    spans: Vec<RowSpan>,
    total_height: u16,
}

/// Screen-space hit-test rectangle mapped back to its row index in `active_rows`.
#[derive(Debug, Clone, Copy)]
struct RowHitRect {
    row_index: usize,
    rect: Rect,
}

/// Direction to advance or rewind focus in [`DocumentSettingsDialog`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SelectionStep {
    Previous,
    Next,
}

/// Modal dialog for configuring per-document disassembly settings and system features.
pub struct DocumentSettingsDialog {
    /// Currently highlighted row index inside the computed active rows table.
    pub selected_index: usize,
    /// `true` while the target machine system picker popup is open.
    pub is_selecting_system: bool,
    /// `true` while the target assembler picker popup is open.
    pub is_selecting_assembler: bool,
    /// Active inline numeric input popup state, if a numeric row is being edited.
    pub editing_number: Option<EditingNumber>,
    /// `true` while editing the inline project description text field.
    pub is_editing_description: bool,
    /// Single-line text editor state for the project description field.
    pub description_input: TextArea<'static>,
    scroll_offset: Cell<u16>,
    dialog_area: Cell<Rect>,
    popup_area: Cell<Rect>,
    popup_offset: Cell<usize>,
    row_rects: RefCell<Vec<RowHitRect>>,
    cached_system_config: RefCell<Option<(String, SystemConfig)>>,
    available_systems: OnceLock<Vec<String>>,
}

impl Default for DocumentSettingsDialog {
    fn default() -> Self {
        Self::new()
    }
}

impl DocumentSettingsDialog {
    #[must_use]
    pub fn new() -> Self {
        Self {
            selected_index: 0,
            is_selecting_system: false,
            is_selecting_assembler: false,
            editing_number: None,
            is_editing_description: false,
            description_input: TextArea::default(),
            scroll_offset: Cell::new(0),
            dialog_area: Cell::new(Rect::default()),
            popup_area: Cell::new(Rect::default()),
            popup_offset: Cell::new(0),
            row_rects: RefCell::new(Vec::new()),
            cached_system_config: RefCell::new(None),
            available_systems: OnceLock::new(),
        }
    }

    fn available_systems(&self) -> &[String] {
        self.available_systems
            .get_or_init(assets::available_systems)
    }

    fn ensure_system_config_cached(&self, system_name: &str) {
        let mut cache = self.cached_system_config.borrow_mut();
        let needs_load = cache
            .as_ref()
            .is_none_or(|(cached_name, _)| cached_name != system_name);
        if needs_load {
            *cache = Some((
                system_name.to_string(),
                assets::load_system_config(system_name),
            ));
        }
    }

    fn cached_system_config(&self, system_name: &str) -> Ref<'_, SystemConfig> {
        self.ensure_system_config_cached(system_name);
        Ref::map(self.cached_system_config.borrow(), |opt| {
            // `ensure_system_config_cached` guarantees `Some` immediately above.
            let (_, cfg) = opt
                .as_ref()
                .unwrap_or_else(|| unreachable!("system config cache was populated"));
            cfg
        })
    }

    fn with_system_config<R>(&self, system_name: &str, f: impl FnOnce(&SystemConfig) -> R) -> R {
        self.ensure_system_config_cached(system_name);
        let cache = self.cached_system_config.borrow();
        let (_, cfg) = cache
            .as_ref()
            .unwrap_or_else(|| unreachable!("system config cache was populated"));
        f(cfg)
    }

    fn active_rows(system_config: &SystemConfig) -> Vec<RowDescriptor> {
        let mut rows = Vec::with_capacity(FIXED_ROWS.len() + system_config.features.len() + 2);
        rows.extend_from_slice(FIXED_ROWS);
        for i in 0..system_config.features.len() {
            rows.push(RowDescriptor::SystemFeature(i));
        }
        if system_config.has_excludes {
            rows.push(RowDescriptor::Checkbox(BoolSetting::ExcludeWellKnownLabels));
        }
        if system_config.has_comments {
            rows.push(RowDescriptor::Checkbox(BoolSetting::ShowSystemComments));
        }
        rows
    }

    fn row_style(selected: bool, theme: &Theme) -> Style {
        if selected {
            Style::default()
                .fg(theme.highlight_fg)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(theme.dialog_fg)
        }
    }

    fn checkbox_span(
        indent: usize,
        label: &str,
        checked: bool,
        selected: bool,
        disabled: bool,
        theme: &Theme,
    ) -> Span<'static> {
        let check_char = if checked { "[X]" } else { "[ ]" };
        let prefix = " ".repeat(indent);
        let style = if disabled {
            let mut s = Style::default()
                .fg(theme.menu_disabled_fg)
                .add_modifier(Modifier::ITALIC);
            if selected {
                s = s.add_modifier(Modifier::BOLD);
            }
            s
        } else {
            Self::row_style(selected, theme)
        };
        Span::styled(format!("{prefix}{check_char} {label}"), style)
    }

    fn render_line(f: &mut Frame, content: Rect, y: u16, widget: Paragraph<'_>) {
        let width = content.width.saturating_sub(4);
        if y >= content.y && y < content.bottom() && width > 0 {
            f.render_widget(widget, Rect::new(content.x.saturating_add(2), y, width, 1));
        }
    }

    /// Computes virtual row spans and total content height for `viewport_height`.
    #[must_use]
    fn compute_row_layout(rows: &[RowDescriptor], viewport_height: u16) -> RowLayout {
        let required_rows: u16 = rows.iter().copied().map(RowDescriptor::visual_height).sum();
        let add_spacer = viewport_height > required_rows;
        let mut spans = Vec::with_capacity(rows.len());
        let mut y = 0u16;
        for &row in rows {
            if matches!(row, RowDescriptor::Description) && add_spacer {
                y = y.saturating_add(1);
            }
            let height = row.visual_height();
            spans.push(RowSpan { y_start: y, height });
            y = y.saturating_add(height);
        }
        RowLayout {
            spans,
            total_height: y,
        }
    }

    fn render_selection_popup(
        f: &mut Frame,
        popup_area: Rect,
        title: &str,
        options: &[String],
        selected_idx: usize,
        theme: &Theme,
    ) -> usize {
        f.render_widget(Clear, popup_area);
        let block = widget::create_dialog_block(title, theme);
        let list_items: Vec<ListItem> = options
            .iter()
            .enumerate()
            .map(|(i, label)| {
                let style = if i == selected_idx {
                    Style::default()
                        .bg(theme.menu_selected_bg)
                        .fg(theme.menu_selected_fg)
                } else {
                    Style::default().bg(theme.menu_bg).fg(theme.menu_fg)
                };
                ListItem::new(label.clone()).style(style)
            })
            .collect();

        let mut list_state = ListState::default();
        list_state.select(Some(selected_idx));

        let list = List::new(list_items)
            .block(block)
            .highlight_style(Style::default().add_modifier(Modifier::BOLD));
        f.render_stateful_widget(list, popup_area, &mut list_state);
        list_state.offset()
    }

    fn select_assembler_index(app_state: &mut AppState, ui_state: &mut UIState, idx: usize) {
        let assemblers = Assembler::all();
        let Some(&assembler) = assemblers.get(idx) else {
            return;
        };
        app_state.settings.assembler = assembler;
        if matches!(
            app_state.settings.assembler,
            Assembler::Kick | Assembler::Ca65
        ) && !app_state.settings.brk_single_byte
        {
            app_state.settings.patch_brk = true;
        }
        Self::sync_disassembly(app_state, ui_state, AssetReload::Keep, Reanalysis::Skip);
    }

    fn cycle_assembler(app_state: &mut AppState, ui_state: &mut UIState, delta: isize) {
        let assemblers = Assembler::all();
        if assemblers.is_empty() {
            return;
        }
        let current_idx = assemblers
            .iter()
            .position(|a| *a == app_state.settings.assembler)
            .unwrap_or(0);
        let new_idx = if delta < 0 {
            (current_idx + assemblers.len() - 1) % assemblers.len()
        } else {
            (current_idx + 1) % assemblers.len()
        };
        Self::select_assembler_index(app_state, ui_state, new_idx);
    }

    fn select_system_index(
        &mut self,
        app_state: &mut AppState,
        ui_state: &mut UIState,
        idx: usize,
    ) {
        let Some(system_name) = self.available_systems().get(idx).cloned() else {
            return;
        };
        app_state.settings.system = System::from(system_name);
        app_state.settings.enabled_features.clear();
        self.selected_index = SYSTEM_ROW_INDEX;
        Self::sync_disassembly(app_state, ui_state, AssetReload::Reload, Reanalysis::Run);
    }

    fn cycle_system(&mut self, app_state: &mut AppState, ui_state: &mut UIState, delta: isize) {
        let systems = self.available_systems();
        if systems.is_empty() {
            return;
        }
        let current_idx = systems
            .iter()
            .position(|p| app_state.settings.system == *p)
            .unwrap_or(0);
        let new_idx = if delta < 0 {
            (current_idx + systems.len() - 1) % systems.len()
        } else {
            (current_idx + 1) % systems.len()
        };
        self.select_system_index(app_state, ui_state, new_idx);
    }

    fn step_selection(&mut self, step: SelectionStep, total_items: usize) {
        if total_items == 0 {
            return;
        }
        self.selected_index = match step {
            SelectionStep::Previous => {
                if self.selected_index == 0 {
                    total_items - 1
                } else {
                    self.selected_index - 1
                }
            }
            SelectionStep::Next => (self.selected_index + 1) % total_items,
        };
    }

    fn step_horizontal(
        &mut self,
        selected_row: Option<RowDescriptor>,
        app_state: &mut AppState,
        ui_state: &mut UIState,
        delta: isize,
    ) {
        match selected_row {
            Some(RowDescriptor::Numeric(setting)) => {
                if setting.step(&mut app_state.settings, delta) {
                    Self::sync_disassembly(
                        app_state,
                        ui_state,
                        AssetReload::Keep,
                        Reanalysis::Skip,
                    );
                }
            }
            Some(RowDescriptor::Assembler) => Self::cycle_assembler(app_state, ui_state, delta),
            Some(RowDescriptor::System) => self.cycle_system(app_state, ui_state, delta),
            _ => {}
        }
    }

    fn activate_row(
        &mut self,
        selected_row: Option<RowDescriptor>,
        app_state: &mut AppState,
        ui_state: &mut UIState,
    ) {
        match selected_row {
            Some(RowDescriptor::Checkbox(setting)) => setting.toggle(app_state, ui_state),
            Some(RowDescriptor::Description) => {
                self.is_editing_description = true;
                let mut textarea = TextArea::default();
                textarea.insert_str(&app_state.settings.description);
                textarea.move_cursor(CursorMove::End);
                self.description_input = textarea;
            }
            Some(RowDescriptor::Numeric(setting)) => {
                let input = setting.get(&app_state.settings).to_string();
                self.editing_number = Some(EditingNumber { setting, input });
            }
            Some(RowDescriptor::Assembler) => {
                self.is_selecting_assembler = true;
            }
            Some(RowDescriptor::System) => {
                self.is_selecting_system = true;
            }
            Some(RowDescriptor::SystemFeature(feat_idx)) => {
                let feature_info =
                    self.with_system_config(app_state.settings.system.as_str(), |cfg| {
                        cfg.features
                            .get(feat_idx)
                            .map(|f| (f.id.clone(), f.default))
                    });
                if let Some((feature_id, default_val)) = feature_info {
                    let current_val = app_state
                        .settings
                        .enabled_features
                        .get(&feature_id)
                        .copied()
                        .unwrap_or(default_val);
                    app_state
                        .settings
                        .enabled_features
                        .insert(feature_id, !current_val);
                    Self::sync_disassembly(
                        app_state,
                        ui_state,
                        AssetReload::Reload,
                        Reanalysis::Run,
                    );
                }
            }
            None => {}
        }
    }

    fn clear_auto_analysis(app_state: &mut AppState, ui_state: &mut UIState) {
        let restore_addr = app_state
            .disassembly
            .get(ui_state.cursor_index)
            .map(|l| l.address);
        let old_sub_cursor = ui_state.sub_cursor_index;

        app_state.clear_auto_analysis();
        Self::restore_cursor(app_state, ui_state, restore_addr, old_sub_cursor);
    }

    fn sync_disassembly(
        app_state: &mut AppState,
        ui_state: &mut UIState,
        reload_assets: AssetReload,
        reanalyze: Reanalysis,
    ) {
        let restore_addr = app_state
            .disassembly
            .get(ui_state.cursor_index)
            .map(|l| l.address);
        let old_sub_cursor = ui_state.sub_cursor_index;

        app_state.apply_settings_change(reload_assets, reanalyze);
        Self::restore_cursor(app_state, ui_state, restore_addr, old_sub_cursor);
    }

    fn restore_cursor(
        app_state: &AppState,
        ui_state: &mut UIState,
        restore_addr: Option<Addr>,
        old_sub_cursor: usize,
    ) {
        if let Some(addr) = restore_addr
            && let Some(new_idx) = app_state.line_index_for_address(addr)
        {
            ui_state.cursor_index = new_idx;
            if let Some(line) = app_state.disassembly.get(new_idx) {
                let counts = DisassemblyView::visual_line_counts(line, app_state);
                if old_sub_cursor < counts.total() {
                    ui_state.sub_cursor_index = old_sub_cursor;
                } else {
                    ui_state.sub_cursor_index = 0;
                }
            }
        }
    }
}

impl Widget for DocumentSettingsDialog {
    fn render(&self, f: &mut Frame, area: Rect, app_state: &AppState, ui_state: &mut UIState) {
        let theme = &ui_state.theme;
        let block = widget::create_dialog_block(" Document Settings ", theme);

        let area = utils::centered_rect_adaptive(60, 60, 60, 28, area);
        self.dialog_area.set(area);
        self.popup_area.set(Rect::default());
        ui_state.active_dialog_area = area;
        f.render_widget(Clear, area);
        f.render_widget(block.clone(), area);

        let inner = block.inner(area);
        if inner.width == 0 || inner.height == 0 {
            self.row_rects.borrow_mut().clear();
            return;
        }

        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Min(1), Constraint::Length(1)])
            .split(inner);
        let content_area = chunks[0];
        let footer_area = chunks[1];

        let settings = &app_state.settings;
        let system_config = self.cached_system_config(settings.system.as_str());
        let rows = Self::active_rows(&system_config);

        let viewport_h = content_area.height;
        let row_layout = Self::compute_row_layout(&rows, viewport_h);

        let mut scroll = self.scroll_offset.get();
        if let Some(&span) = row_layout.spans.get(self.selected_index) {
            let sel_end = span.y_start.saturating_add(span.height);
            if span.y_start < scroll {
                scroll = span.y_start;
            } else if viewport_h > 0 && sel_end > scroll.saturating_add(viewport_h) {
                scroll = sel_end.saturating_sub(viewport_h);
            }
        }
        scroll = scroll.min(row_layout.total_height.saturating_sub(viewport_h));
        self.scroll_offset.set(scroll);

        let mut row_rects = self.row_rects.borrow_mut();
        row_rects.clear();
        let row_width = content_area.width.saturating_sub(4);
        let mut record_row = |row_index: usize, screen_y: u16| {
            if row_width > 0 {
                row_rects.push(RowHitRect {
                    row_index,
                    rect: Rect::new(content_area.x.saturating_add(2), screen_y, row_width, 1),
                });
            }
        };

        let visible_screen_y = |virtual_y: u16| -> Option<u16> {
            if virtual_y >= scroll && virtual_y < scroll.saturating_add(viewport_h) {
                Some(content_area.y.saturating_add(virtual_y - scroll))
            } else {
                None
            }
        };

        for (idx, (&row, &span)) in rows.iter().zip(row_layout.spans.iter()).enumerate() {
            let row_start = span.y_start;
            let selected = self.selected_index == idx;
            let style = Self::row_style(selected, theme);

            match row {
                RowDescriptor::Checkbox(setting) => {
                    if let Some(screen_y) = visible_screen_y(row_start) {
                        let span = Self::checkbox_span(
                            0,
                            setting.label(),
                            setting.get(settings),
                            selected,
                            setting.is_disabled(settings),
                            theme,
                        );
                        Self::render_line(f, content_area, screen_y, Paragraph::new(span));
                        record_row(idx, screen_y);
                    }
                }
                RowDescriptor::Description => {
                    if let Some(screen_y) = visible_screen_y(row_start) {
                        let title = if self.is_editing_description {
                            "Description (Enter to save):"
                        } else {
                            "Description:"
                        };
                        Self::render_line(
                            f,
                            content_area,
                            screen_y,
                            Paragraph::new(title).style(style),
                        );
                        record_row(idx, screen_y);
                    }
                    if let Some(screen_y) = visible_screen_y(row_start.saturating_add(1))
                        && row_width > 0
                    {
                        let desc_rect =
                            Rect::new(content_area.x.saturating_add(2), screen_y, row_width, 1);
                        if self.is_editing_description {
                            let mut textarea = self.description_input.clone();
                            textarea.set_style(
                                Style::default()
                                    .fg(theme.highlight_fg)
                                    .bg(theme.menu_selected_bg),
                            );
                            textarea.set_cursor_style(
                                Style::default().add_modifier(Modifier::REVERSED),
                            );
                            textarea.set_cursor_line_style(Style::default());
                            f.render_widget(&textarea, desc_rect);
                        } else {
                            let value = if settings.description.is_empty() {
                                "(empty)"
                            } else {
                                settings.description.as_str()
                            };
                            f.render_widget(Paragraph::new(value).style(style), desc_rect);
                        }
                        record_row(idx, screen_y);
                    }
                }
                RowDescriptor::Numeric(setting) => {
                    if let Some(screen_y) = visible_screen_y(row_start) {
                        let value_str = match &self.editing_number {
                            Some(editing) if editing.setting == setting => editing.input.clone(),
                            _ => setting.display_value(settings),
                        };
                        let text = format!("{}: < {value_str} >", setting.label());
                        Self::render_line(
                            f,
                            content_area,
                            screen_y,
                            Paragraph::new(text).style(style),
                        );
                        record_row(idx, screen_y);
                    }
                }
                RowDescriptor::Assembler | RowDescriptor::System => {
                    if let Some(screen_y) = visible_screen_y(row_start) {
                        let text = if matches!(row, RowDescriptor::Assembler) {
                            format!("Assembler: < {} >", settings.assembler)
                        } else {
                            format!("Target System: < {} >", settings.system)
                        };
                        Self::render_line(
                            f,
                            content_area,
                            screen_y,
                            Paragraph::new(text).style(style),
                        );
                        record_row(idx, screen_y);
                    }
                }
                RowDescriptor::SystemFeature(feat_idx) => {
                    let checkbox_virtual_y = if feat_idx == 0 {
                        if let Some(header_y) = visible_screen_y(row_start) {
                            Self::render_line(
                                f,
                                content_area,
                                header_y,
                                Paragraph::new(Span::styled(
                                    "System Labels:",
                                    Style::default().add_modifier(Modifier::BOLD),
                                )),
                            );
                        }
                        row_start.saturating_add(1)
                    } else {
                        row_start
                    };
                    if let Some(feature) = system_config.features.get(feat_idx)
                        && let Some(screen_y) = visible_screen_y(checkbox_virtual_y)
                    {
                        let is_enabled = settings
                            .enabled_features
                            .get(&feature.id)
                            .copied()
                            .unwrap_or(feature.default);
                        let span = Self::checkbox_span(
                            2,
                            &feature.name,
                            is_enabled,
                            selected,
                            false,
                            theme,
                        );
                        Self::render_line(f, content_area, screen_y, Paragraph::new(span));
                        record_row(idx, screen_y);
                    }
                }
            }
        }
        drop(row_rects);

        let footer_text = if self.is_editing_description {
            "Enter: Save  |  Esc: Cancel"
        } else if self.editing_number.is_some() {
            "0-9: Type  |  Ctrl+U: Clear  |  Enter: Save  |  Esc: Cancel"
        } else if self.is_selecting_system || self.is_selecting_assembler {
            "↑↓/jk: Select  |  Enter/Esc: Close"
        } else {
            "↑↓/jk: Move  |  ←→/hl: Adjust  |  Space/Enter: Toggle  |  Esc: Close"
        };
        f.render_widget(
            Paragraph::new(footer_text)
                .alignment(Alignment::Center)
                .style(Style::default().fg(theme.comment)),
            footer_area,
        );

        if self.is_selecting_system {
            let systems = self.available_systems();
            let selected_idx = systems
                .iter()
                .position(|p| settings.system == *p)
                .unwrap_or(0);
            let popup_area = utils::centered_rect_adaptive(40, 50, 50, 10, area);
            self.popup_area.set(popup_area);
            ui_state.active_dialog_area = popup_area;
            let offset = Self::render_selection_popup(
                f,
                popup_area,
                " Select System ",
                systems,
                selected_idx,
                theme,
            );
            self.popup_offset.set(offset);
        }

        if self.is_selecting_assembler {
            let assemblers = Assembler::all();
            let options: Vec<String> = assemblers.iter().map(ToString::to_string).collect();
            let selected_idx = assemblers
                .iter()
                .position(|a| *a == settings.assembler)
                .unwrap_or(0);
            let popup_area = utils::centered_rect_adaptive(40, 30, 30, 8, area);
            self.popup_area.set(popup_area);
            ui_state.active_dialog_area = popup_area;
            let offset = Self::render_selection_popup(
                f,
                popup_area,
                " Select Assembler ",
                &options,
                selected_idx,
                theme,
            );
            self.popup_offset.set(offset);
        }

        if let Some(editing) = &self.editing_number {
            let popup_area = utils::centered_rect_adaptive(30, 40, 0, 3, area);
            self.popup_area.set(popup_area);
            ui_state.active_dialog_area = popup_area;
            f.render_widget(Clear, popup_area);
            let title = format!(" Edit {} ", editing.setting.label());
            let block = widget::create_dialog_block(&title, theme);

            let widget = Paragraph::new(editing.input.as_str())
                .style(
                    Style::default()
                        .fg(theme.highlight_fg)
                        .add_modifier(Modifier::BOLD),
                )
                .block(block);
            f.render_widget(widget, popup_area);

            if popup_area.width > 2 && popup_area.height > 1 {
                let cursor_x = (popup_area.x + 1 + editing.input.chars().count() as u16)
                    .min(popup_area.right().saturating_sub(2));
                f.set_cursor_position((cursor_x, popup_area.y + 1));
            }
        }
    }

    fn handle_input(
        &mut self,
        key: KeyEvent,
        app_state: &mut AppState,
        ui_state: &mut UIState,
    ) -> WidgetResult {
        if self.is_editing_description {
            match key.code {
                KeyCode::Esc => {
                    self.is_editing_description = false;
                    self.description_input = TextArea::default();
                    ui_state.set_status_message("Ready");
                }
                KeyCode::Enter => {
                    app_state.settings.description =
                        self.description_input.lines().join("").trim().to_string();
                    self.is_editing_description = false;
                }
                _ => {
                    widget::single_line_textarea_input(&mut self.description_input, key);
                }
            }
            return WidgetResult::Handled;
        }

        if let Some(editing) = self.editing_number.as_mut() {
            match key.code {
                KeyCode::Esc => {
                    self.editing_number = None;
                }
                KeyCode::Enter | KeyCode::Char(' ') => {
                    let bounds = editing.setting.bounds();
                    if let Ok(val) = editing.input.parse::<usize>()
                        && (bounds.min..=bounds.max).contains(&val)
                    {
                        editing.setting.set(&mut app_state.settings, val);
                        self.editing_number = None;
                        Self::sync_disassembly(
                            app_state,
                            ui_state,
                            AssetReload::Keep,
                            Reanalysis::Skip,
                        );
                    } else {
                        ui_state.set_status_message(format!(
                            "Enter a value from {} to {}",
                            bounds.min, bounds.max
                        ));
                        editing.input.clear();
                    }
                }
                KeyCode::Char('u') if key.modifiers == KeyModifiers::CONTROL => {
                    editing.input.clear();
                }
                KeyCode::Backspace => {
                    editing.input.pop();
                }
                KeyCode::Char(c)
                    if !key
                        .modifiers
                        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                        && c.is_ascii_digit()
                        && editing.input.len() < 4 =>
                {
                    editing.input.push(c);
                }
                _ => {}
            }
            return WidgetResult::Handled;
        }

        if self.is_selecting_system {
            let no_ctrl_alt = !key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
            match key.code {
                KeyCode::Esc | KeyCode::Enter | KeyCode::Char(' ') => {
                    self.is_selecting_system = false;
                }
                KeyCode::Up => self.cycle_system(app_state, ui_state, -1),
                KeyCode::Char('k') if no_ctrl_alt => self.cycle_system(app_state, ui_state, -1),
                KeyCode::Down => self.cycle_system(app_state, ui_state, 1),
                KeyCode::Char('j') if no_ctrl_alt => self.cycle_system(app_state, ui_state, 1),
                _ => {}
            }
            return WidgetResult::Handled;
        }

        if self.is_selecting_assembler {
            let no_ctrl_alt = !key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
            match key.code {
                KeyCode::Esc | KeyCode::Enter | KeyCode::Char(' ') => {
                    self.is_selecting_assembler = false;
                }
                KeyCode::Up => Self::cycle_assembler(app_state, ui_state, -1),
                KeyCode::Char('k') if no_ctrl_alt => Self::cycle_assembler(app_state, ui_state, -1),
                KeyCode::Down => Self::cycle_assembler(app_state, ui_state, 1),
                KeyCode::Char('j') if no_ctrl_alt => Self::cycle_assembler(app_state, ui_state, 1),
                _ => {}
            }
            return WidgetResult::Handled;
        }

        let rows = self.with_system_config(app_state.settings.system.as_str(), Self::active_rows);
        let total_items = rows.len();
        let selected_row = rows.get(self.selected_index).copied();
        let no_ctrl_alt = !key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);

        match key.code {
            KeyCode::Esc => {
                ui_state.set_status_message("Ready");
                Self::sync_disassembly(app_state, ui_state, AssetReload::Keep, Reanalysis::Skip);
                return WidgetResult::Close;
            }
            KeyCode::Up => self.step_selection(SelectionStep::Previous, total_items),
            KeyCode::Char('k') if no_ctrl_alt => {
                self.step_selection(SelectionStep::Previous, total_items);
            }
            KeyCode::Down => self.step_selection(SelectionStep::Next, total_items),
            KeyCode::Char('j') if no_ctrl_alt => {
                self.step_selection(SelectionStep::Next, total_items);
            }
            KeyCode::Home => {
                self.selected_index = 0;
            }
            KeyCode::End => {
                self.selected_index = total_items.saturating_sub(1);
            }
            KeyCode::PageUp => {
                self.selected_index = self.selected_index.saturating_sub(8);
            }
            KeyCode::PageDown => {
                self.selected_index = (self.selected_index + 8).min(total_items.saturating_sub(1));
            }
            KeyCode::Left => {
                self.step_horizontal(selected_row, app_state, ui_state, -1);
            }
            KeyCode::Char('h') if no_ctrl_alt => {
                self.step_horizontal(selected_row, app_state, ui_state, -1);
            }
            KeyCode::Right => {
                self.step_horizontal(selected_row, app_state, ui_state, 1);
            }
            KeyCode::Char('l') if no_ctrl_alt => {
                self.step_horizontal(selected_row, app_state, ui_state, 1);
            }
            KeyCode::Enter | KeyCode::Char(' ') => {
                self.activate_row(selected_row, app_state, ui_state);
            }
            _ => {}
        }
        WidgetResult::Handled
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

        if self.is_editing_description || self.editing_number.is_some() {
            if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left)) {
                let target_area = if self.editing_number.is_some() {
                    self.popup_area.get()
                } else {
                    dialog_area
                };
                if (self.editing_number.is_some()
                    && widget::is_close_button_click(target_area, mouse))
                    || !widget::rect_contains(target_area, mouse.column, mouse.row)
                {
                    self.editing_number = None;
                    self.is_editing_description = false;
                }
            }
            return WidgetResult::Handled;
        }

        if self.is_selecting_system || self.is_selecting_assembler {
            match mouse.kind {
                MouseEventKind::ScrollUp => {
                    if self.is_selecting_system {
                        self.cycle_system(app_state, ui_state, -1);
                    } else {
                        Self::cycle_assembler(app_state, ui_state, -1);
                    }
                }
                MouseEventKind::ScrollDown => {
                    if self.is_selecting_system {
                        self.cycle_system(app_state, ui_state, 1);
                    } else {
                        Self::cycle_assembler(app_state, ui_state, 1);
                    }
                }
                MouseEventKind::Down(MouseButton::Left) => {
                    let popup_area = self.popup_area.get();
                    if widget::is_close_button_click(popup_area, mouse)
                        || !widget::rect_contains(popup_area, mouse.column, mouse.row)
                    {
                        self.is_selecting_system = false;
                        self.is_selecting_assembler = false;
                    } else if let Some(idx) =
                        widget::popup_clicked_index(popup_area, self.popup_offset.get(), mouse)
                    {
                        if self.is_selecting_system {
                            self.select_system_index(app_state, ui_state, idx);
                            self.is_selecting_system = false;
                        } else {
                            Self::select_assembler_index(app_state, ui_state, idx);
                            self.is_selecting_assembler = false;
                        }
                    }
                }
                _ => {}
            }
            return WidgetResult::Handled;
        }

        let rows = self.with_system_config(app_state.settings.system.as_str(), Self::active_rows);
        let total_items = rows.len();

        match mouse.kind {
            MouseEventKind::ScrollUp => {
                self.step_selection(SelectionStep::Previous, total_items);
                WidgetResult::Handled
            }
            MouseEventKind::ScrollDown => {
                self.step_selection(SelectionStep::Next, total_items);
                WidgetResult::Handled
            }
            MouseEventKind::Down(MouseButton::Left) => {
                if !widget::rect_contains(dialog_area, mouse.column, mouse.row) {
                    ui_state.set_status_message("Ready");
                    Self::sync_disassembly(
                        app_state,
                        ui_state,
                        AssetReload::Keep,
                        Reanalysis::Skip,
                    );
                    return WidgetResult::Close;
                }
                let clicked_idx = self
                    .row_rects
                    .borrow()
                    .iter()
                    .find(|hit| widget::rect_contains(hit.rect, mouse.column, mouse.row))
                    .map(|hit| hit.row_index);
                if let Some(idx) = clicked_idx {
                    self.selected_index = idx;
                    let selected_row = rows.get(idx).copied();
                    self.activate_row(selected_row, app_state, ui_state);
                }
                WidgetResult::Handled
            }
            _ => WidgetResult::Handled,
        }
    }

    fn handle_close_click(&mut self) -> WidgetResult {
        if self.is_editing_description
            || self.editing_number.is_some()
            || self.is_selecting_system
            || self.is_selecting_assembler
        {
            self.is_editing_description = false;
            self.editing_number = None;
            self.is_selecting_system = false;
            self.is_selecting_assembler = false;
            WidgetResult::Handled
        } else {
            WidgetResult::Close
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyEvent, KeyModifiers};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Cell as BufferCell;

    #[test]
    fn test_document_settings_esc_cancels_all_submodes_before_closing() {
        let mut app_state = AppState::new();
        let mut ui_state = UIState::new(Theme::default());
        let mut dialog = DocumentSettingsDialog::new();

        // 1. Esc while editing number cancels only numeric editing.
        dialog.editing_number = Some(EditingNumber {
            setting: NumericSetting::FillRunThreshold,
            input: "16".to_string(),
        });
        assert_eq!(
            dialog.handle_input(
                KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
                &mut app_state,
                &mut ui_state,
            ),
            WidgetResult::Handled
        );
        assert_eq!(dialog.editing_number, None);

        // 2. Esc while editing description cancels description editing and keeps dialog open.
        dialog.is_editing_description = true;
        dialog.description_input.insert_str("unsaved draft");
        assert_eq!(
            dialog.handle_input(
                KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
                &mut app_state,
                &mut ui_state,
            ),
            WidgetResult::Handled
        );
        assert!(!dialog.is_editing_description);
        assert!(dialog.description_input.lines().join("").is_empty());

        // 3. Esc while selecting system or assembler closes the popup without closing the dialog.
        dialog.is_selecting_system = true;
        assert_eq!(
            dialog.handle_input(
                KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
                &mut app_state,
                &mut ui_state,
            ),
            WidgetResult::Handled
        );
        assert!(!dialog.is_selecting_system);

        dialog.is_selecting_assembler = true;
        assert_eq!(
            dialog.handle_input(
                KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
                &mut app_state,
                &mut ui_state,
            ),
            WidgetResult::Handled
        );
        assert!(!dialog.is_selecting_assembler);

        // 4. Esc in top-level state closes the dialog and sets status to "Ready".
        assert_eq!(
            dialog.handle_input(
                KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
                &mut app_state,
                &mut ui_state,
            ),
            WidgetResult::Close
        );
        assert_eq!(ui_state.status_message.as_deref(), Some("Ready"));
    }

    #[test]
    fn test_document_settings_invalid_numeric_input_recovers_cleanly() {
        let mut app_state = AppState::new();
        let mut ui_state = UIState::new(Theme::default());
        let mut dialog = DocumentSettingsDialog::new();
        dialog.editing_number = Some(EditingNumber {
            setting: NumericSetting::MaxXrefCount,
            input: "99".to_string(),
        });

        let res = dialog.handle_input(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(res, WidgetResult::Handled);
        assert_eq!(
            dialog.editing_number,
            Some(EditingNumber {
                setting: NumericSetting::MaxXrefCount,
                input: String::new(),
            })
        );
        assert_eq!(
            ui_state.status_message.as_deref(),
            Some("Enter a value from 0 to 40")
        );
    }

    #[test]
    fn test_document_settings_numeric_row_edit_and_step_roundtrip() {
        let mut app_state = AppState::new();
        let mut ui_state = UIState::new(Theme::default());
        let mut dialog = DocumentSettingsDialog::new();

        // Select FillRunThreshold row via descriptor table and step down to 0 ("off").
        let fill_idx = FIXED_ROWS
            .iter()
            .position(|r| *r == RowDescriptor::Numeric(NumericSetting::FillRunThreshold))
            .expect("FillRunThreshold row must exist");
        dialog.selected_index = fill_idx;
        app_state.settings.fill_run_threshold = 1;

        dialog.handle_input(
            KeyEvent::new(KeyCode::Left, KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(app_state.settings.fill_run_threshold, 0);
        assert_eq!(
            NumericSetting::FillRunThreshold.display_value(&app_state.settings),
            "off"
        );

        // Press Enter to open inline editor, type "24", and commit with Enter.
        dialog.handle_input(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(
            dialog.editing_number,
            Some(EditingNumber {
                setting: NumericSetting::FillRunThreshold,
                input: "0".to_string(),
            })
        );
        dialog.handle_input(
            KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        for ch in ['2', '4'] {
            dialog.handle_input(
                KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE),
                &mut app_state,
                &mut ui_state,
            );
        }
        dialog.handle_input(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.editing_number, None);
        assert_eq!(app_state.settings.fill_run_threshold, 24);
    }

    #[test]
    fn test_document_settings_render_standard_small_and_popup_states() {
        let app_state = AppState::new();
        let mut ui_state = UIState::new(Theme::default());
        let mut dialog = DocumentSettingsDialog::new();

        for (w, h) in [(80, 28), (80, 24), (20, 10), (3, 3)] {
            let backend = TestBackend::new(w, h);
            let mut terminal =
                Terminal::new(backend).expect("creating test terminal should succeed");
            terminal
                .draw(|f| {
                    let area = f.area();
                    dialog.render(f, area, &app_state, &mut ui_state);
                })
                .expect("drawing DocumentSettingsDialog should succeed");
        }

        // Render active popups (system selector, assembler selector, numeric editor, description editor).
        dialog.is_selecting_system = true;
        dialog.is_selecting_assembler = true;
        dialog.editing_number = Some(EditingNumber {
            setting: NumericSetting::BytesPerLine,
            input: "16".to_string(),
        });
        dialog.is_editing_description = true;
        let backend = TestBackend::new(80, 28);
        let mut terminal =
            Terminal::new(backend).expect("creating popup test terminal should succeed");
        terminal
            .draw(|f| {
                let area = f.area();
                dialog.render(f, area, &app_state, &mut ui_state);
            })
            .expect("drawing DocumentSettingsDialog popups should succeed");
    }

    #[test]
    fn test_document_settings_scrolls_bottom_rows_into_view_on_24_row_terminal() {
        let app_state = AppState::new();
        let mut ui_state = UIState::new(Theme::default());
        let mut dialog = DocumentSettingsDialog::new();

        let system_config = assets::load_system_config(app_state.settings.system.as_str());
        let rows = DocumentSettingsDialog::active_rows(&system_config);
        dialog.selected_index = rows.len() - 1;

        let backend = TestBackend::new(80, 24);
        let mut terminal = Terminal::new(backend).expect("creating test terminal should succeed");
        terminal
            .draw(|f| {
                dialog.render(f, f.area(), &app_state, &mut ui_state);
            })
            .expect("drawing scrolled DocumentSettingsDialog should succeed");

        let rendered: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(BufferCell::symbol)
            .collect();
        assert!(
            rendered.contains("Show system comments"),
            "selecting bottom row on 80x24 must scroll it into view; rendered={rendered}"
        );
        assert!(
            dialog.scroll_offset.get() > 0,
            "viewport scroll offset must advance on short 24-row terminal"
        );
    }

    #[test]
    fn test_document_settings_vim_keys_ctrl_u_and_mouse() {
        let mut app_state = AppState::new();
        let mut ui_state = UIState::new(Theme::default());
        let mut dialog = DocumentSettingsDialog::new();

        // j/k/Home/End navigation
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
        dialog.handle_input(
            KeyEvent::new(KeyCode::End, KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert!(dialog.selected_index > 10);
        dialog.handle_input(
            KeyEvent::new(KeyCode::Home, KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.selected_index, 0);

        // h/l on Numeric row + Ctrl+U clear
        let bytes_idx = FIXED_ROWS
            .iter()
            .position(|r| *r == RowDescriptor::Numeric(NumericSetting::BytesPerLine))
            .expect("BytesPerLine row must exist");
        dialog.selected_index = bytes_idx;
        let orig_bytes = app_state.settings.bytes_per_line;
        dialog.handle_input(
            KeyEvent::new(KeyCode::Char('l'), KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(app_state.settings.bytes_per_line, orig_bytes + 1);
        dialog.handle_input(
            KeyEvent::new(KeyCode::Char('h'), KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(app_state.settings.bytes_per_line, orig_bytes);

        dialog.handle_input(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        dialog.handle_input(
            KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(
            dialog.editing_number.as_ref().map(|e| e.input.as_str()),
            Some("")
        );
        dialog.editing_number = None;

        // Render and test mouse click on first checkbox row and outside click close.
        let backend = TestBackend::new(100, 32);
        let mut terminal = Terminal::new(backend).expect("creating test terminal should succeed");
        terminal
            .draw(|f| {
                dialog.render(f, f.area(), &app_state, &mut ui_state);
            })
            .expect("drawing DocumentSettingsDialog should succeed");

        let first_rect = dialog
            .row_rects
            .borrow()
            .first()
            .expect("first row rect must be recorded")
            .rect;
        let before = app_state.settings.all_labels;
        dialog.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: first_rect.x,
                row: first_rect.y,
                modifiers: KeyModifiers::NONE,
            },
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(
            app_state.settings.all_labels, !before,
            "clicking first checkbox row must toggle all_labels"
        );

        let close_res = dialog.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: 0,
                row: 0,
                modifiers: KeyModifiers::NONE,
            },
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(close_res, WidgetResult::Close);
    }

    #[test]
    fn test_document_settings_popup_close_x_closes_only_popup() {
        let mut app_state = AppState::new();
        let mut ui_state = UIState::new(Theme::default());
        let mut dialog = DocumentSettingsDialog::new();
        let mut terminal = Terminal::new(TestBackend::new(100, 32)).expect("create test terminal");

        let click = |col: u16, row: u16| MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: col,
            row,
            modifiers: KeyModifiers::NONE,
        };

        dialog.is_selecting_system = true;
        terminal
            .draw(|f| dialog.render(f, f.area(), &app_state, &mut ui_state))
            .expect("draw DocumentSettingsDialog with Select System popup");
        let sys_popup = dialog.popup_area.get();
        assert_eq!(ui_state.active_dialog_area, sys_popup);
        assert_eq!(
            dialog.handle_mouse(
                click(sys_popup.right() - 2, sys_popup.y),
                &mut app_state,
                &mut ui_state
            ),
            WidgetResult::Handled
        );
        assert!(!dialog.is_selecting_system);

        dialog.is_selecting_assembler = true;
        terminal
            .draw(|f| dialog.render(f, f.area(), &app_state, &mut ui_state))
            .expect("draw DocumentSettingsDialog with Select Assembler popup");
        assert_eq!(dialog.handle_close_click(), WidgetResult::Handled);
        assert!(!dialog.is_selecting_assembler);

        dialog.editing_number = Some(EditingNumber {
            setting: NumericSetting::MaxXrefCount,
            input: "5".to_string(),
        });
        terminal
            .draw(|f| dialog.render(f, f.area(), &app_state, &mut ui_state))
            .expect("draw DocumentSettingsDialog with numeric popup");
        let num_popup = dialog.popup_area.get();
        assert_eq!(ui_state.active_dialog_area, num_popup);
        assert_eq!(
            dialog.handle_mouse(
                click(num_popup.right() - 2, num_popup.y),
                &mut app_state,
                &mut ui_state
            ),
            WidgetResult::Handled
        );
        assert!(dialog.editing_number.is_none());
        assert_eq!(dialog.handle_close_click(), WidgetResult::Close);
    }
}
