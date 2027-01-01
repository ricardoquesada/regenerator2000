//! Unified modal file-browser dialog for opening files/containers, saving projects, and exporting.

use crate::event::ExportFormat;
use crate::exporter;
use crate::parser::crt::{self, CartridgeLoadSource};
use crate::parser::d64::{self, FileType};
use crate::parser::t64;
use crate::state::actions::AppAction;
use crate::state::{AppState, GlobalConfigUpdate};
use crate::ui::dialog_confirmation::ConfirmationDialog;
use crate::ui::dialog_container_picker::ContainerPickerDialog;
use crate::ui::dialog_crt_picker::CrtBankPickerDialog;
use crate::ui::widget::{self, Widget, WidgetResult};
use crate::ui_state::UIState;
use crate::utils;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph};
use ratatui_textarea::{CursorMove, TextArea};
use regenerator2000_core::navigation;
use std::cell::{Cell, RefCell};
use std::env;
use std::fs;
use std::path::{self, Component, Path, PathBuf};

/// Lexically normalizes a directory path to an absolute path without `.` or `..`
/// components, preserving symlinks (unlike [`fs::canonicalize`]).
#[must_use]
fn normalize_dir_path(path: &Path) -> PathBuf {
    let abs = if path.as_os_str().is_empty() {
        env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
    } else if path.is_relative() {
        path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
    } else {
        path.to_path_buf()
    };

    let mut normalized = PathBuf::new();
    let mut has_root = false;
    let mut normal_depth: usize = 0;

    for component in abs.components() {
        match component {
            Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            Component::RootDir => {
                normalized.push(component.as_os_str());
                has_root = true;
            }
            Component::CurDir => {}
            Component::Normal(part) => {
                normalized.push(part);
                normal_depth += 1;
            }
            Component::ParentDir => {
                if normal_depth > 0 {
                    normalized.pop();
                    normal_depth -= 1;
                } else if !has_root {
                    normalized.push(component.as_os_str());
                }
            }
        }
    }

    if normalized.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        normalized
    }
}

/// Focus target inside [`FileBrowserDialog`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileBrowserFocus {
    /// Keyboard focus is in the editable filename input box.
    Filename,
    /// Keyboard focus is in the directory entry list.
    DirectoryList,
}

/// Operation mode for [`FileBrowserDialog`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileBrowserMode {
    /// Browse and open a binary, container image, or `.regen2000proj` file.
    OpenProjectOrFile,
    /// Browse and import VICE `.lbl` labels.
    ImportViceLabels,
    /// Save the active project to a `.regen2000proj` file.
    SaveProject,
    /// Export disassembly in the selected [`ExportFormat`].
    Export(ExportFormat),
    /// Export VICE `.lbl` labels.
    ExportLabels,
}

impl FileBrowserMode {
    /// Returns `true` when the dialog includes a filename input box and overwrite confirmation.
    #[must_use]
    pub fn is_save_or_export(self) -> bool {
        matches!(
            self,
            Self::SaveProject | Self::Export(_) | Self::ExportLabels
        )
    }

    /// Returns the required target file extension (without leading dot) for save/export modes.
    #[must_use]
    pub fn target_extension(self) -> Option<&'static str> {
        match self {
            Self::SaveProject => Some("regen2000proj"),
            Self::Export(ExportFormat::Asm) => Some("asm"),
            Self::Export(ExportFormat::Html) => Some("html"),
            Self::ExportLabels => Some("lbl"),
            Self::OpenProjectOrFile | Self::ImportViceLabels => None,
        }
    }

    /// Returns the list of file extensions shown in the directory browser.
    #[must_use]
    fn filter_extensions(self) -> Vec<String> {
        match self {
            Self::OpenProjectOrFile => [
                "bin",
                "raw",
                "prg",
                "sid",
                "crt",
                "vsf",
                "t64",
                "d64",
                "d71",
                "d81",
                "dis65",
                "regen2000proj",
            ]
            .into_iter()
            .map(str::to_string)
            .collect(),
            Self::ImportViceLabels | Self::ExportLabels => vec!["lbl".to_string()],
            Self::SaveProject => vec!["regen2000proj".to_string()],
            Self::Export(ExportFormat::Asm) => vec!["asm".to_string()],
            Self::Export(ExportFormat::Html) => vec!["html".to_string()],
        }
    }

    /// Returns the modal title bar text for this mode.
    #[must_use]
    fn dialog_title(self) -> &'static str {
        match self {
            Self::OpenProjectOrFile => {
                " Open File (Enter to Open, Backspace to Go Back, Esc to Cancel) "
            }
            Self::ImportViceLabels => {
                " Import VICE Labels (Enter to Import, Backspace to Go Back, Esc to Cancel) "
            }
            Self::SaveProject => " Save Project As (Tab to Switch Focus, Esc to Cancel) ",
            Self::Export(ExportFormat::Asm) => " Export to .asm as... (Tab to Switch Focus) ",
            Self::Export(ExportFormat::Html) => " Export to .html as... (Tab to Switch Focus) ",
            Self::ExportLabels => " Export Labels As... (Tab to Switch Focus) ",
        }
    }

    /// Returns the [`AppAction`] wrapped by `ConfirmationDialog` when overwriting an existing file.
    #[must_use]
    fn confirm_action(self) -> Option<AppAction> {
        match self {
            Self::SaveProject => Some(AppAction::SaveAs),
            Self::Export(ExportFormat::Asm) => Some(AppAction::ExportAsmAs),
            Self::Export(ExportFormat::Html) => Some(AppAction::ExportHtmlAs),
            Self::ExportLabels => Some(AppAction::ExportViceLabels),
            Self::OpenProjectOrFile | Self::ImportViceLabels => None,
        }
    }

    /// Returns `true` if `action` is the confirmation callback for this save/export mode.
    #[must_use]
    fn matches_confirmed_action(self, action: &AppAction) -> bool {
        let AppAction::Confirmed(inner) = action else {
            return false;
        };
        matches!(
            (self, inner.as_ref()),
            (Self::SaveProject, AppAction::SaveAs)
                | (
                    Self::Export(_),
                    AppAction::ExportAsmAs | AppAction::ExportHtmlAs
                )
                | (Self::ExportLabels, AppAction::ExportViceLabels)
        )
    }
}

/// Unified file-browser dialog for opening binaries/projects, importing VICE labels,
/// saving projects, and exporting assembly, HTML, or VICE label files.
pub struct FileBrowserDialog {
    /// Active browser workflow mode.
    pub mode: FileBrowserMode,
    /// Single-line filename editor shown in save and export modes.
    pub textarea: TextArea<'static>,
    /// Currently displayed filesystem directory.
    pub current_dir: PathBuf,
    /// Filtered directory entries (including optional `..` parent entry).
    pub files: Vec<PathBuf>,
    /// Currently highlighted entry index inside [`Self::files`].
    pub selected_index: usize,
    /// Lowercase file extensions shown when browsing files.
    pub filter_extensions: Vec<String>,
    /// Stack of visited directories for `Backspace` navigation.
    pub history: Vec<PathBuf>,
    /// Current keyboard focus target inside the dialog.
    pub focus: FileBrowserFocus,
    /// Active nested confirmation sub-dialog when overwriting an existing file.
    pub sub_dialog: Option<Box<dyn Widget>>,
    dialog_area: Cell<Rect>,
    list_area: Cell<Rect>,
    filename_area: Cell<Rect>,
    list_state: RefCell<ListState>,
}

impl FileBrowserDialog {
    #[must_use]
    fn new_with_mode(
        mode: FileBrowserMode,
        initial_filename: Option<String>,
        current_dir: PathBuf,
    ) -> Self {
        let mut textarea = TextArea::default();
        if let Some(filename) = initial_filename {
            textarea.insert_str(filename);
            textarea.move_cursor(CursorMove::End);
        }
        let focus = if mode.is_save_or_export() {
            FileBrowserFocus::Filename
        } else {
            FileBrowserFocus::DirectoryList
        };
        let mut dialog = Self {
            mode,
            textarea,
            current_dir: normalize_dir_path(&current_dir),
            files: Vec::new(),
            selected_index: 0,
            filter_extensions: mode.filter_extensions(),
            history: Vec::new(),
            focus,
            sub_dialog: None,
            dialog_area: Cell::new(Rect::default()),
            list_area: Cell::new(Rect::default()),
            filename_area: Cell::new(Rect::default()),
            list_state: RefCell::new(ListState::default()),
        };
        dialog.refresh_files();
        dialog
    }

    /// Creates a file browser dialog for opening a binary, container, or project file.
    #[must_use]
    pub fn new_open(current_dir: PathBuf) -> Self {
        Self::new_with_mode(FileBrowserMode::OpenProjectOrFile, None, current_dir)
    }

    /// Creates a file browser dialog for importing VICE `.lbl` labels.
    #[must_use]
    pub fn new_import_vice_labels(current_dir: PathBuf, last_path: Option<PathBuf>) -> Self {
        let start_dir = last_path
            .as_deref()
            .and_then(Path::parent)
            .filter(|p| !p.as_os_str().is_empty())
            .map_or(current_dir, Path::to_path_buf);
        let mut dialog = Self::new_with_mode(FileBrowserMode::ImportViceLabels, None, start_dir);
        let parent_dir = dialog.current_dir.parent();
        if let Some(path) = last_path
            && let Some(filename) = path.file_name()
            && let Some(pos) = dialog.files.iter().position(|f| {
                parent_dir.is_none_or(|parent| f != parent)
                    && !f.is_dir()
                    && f.file_name() == Some(filename)
            })
        {
            dialog.selected_index = pos;
        }
        dialog
    }

    /// Creates a file browser dialog for saving a `.regen2000proj` project file.
    #[must_use]
    pub fn new_save_project(initial_filename: Option<String>, current_dir: PathBuf) -> Self {
        Self::new_with_mode(FileBrowserMode::SaveProject, initial_filename, current_dir)
    }

    /// Creates a file browser dialog for exporting `.asm` or `.html` output.
    #[must_use]
    pub fn new_export(
        initial_filename: Option<String>,
        format: ExportFormat,
        current_dir: PathBuf,
    ) -> Self {
        Self::new_with_mode(
            FileBrowserMode::Export(format),
            initial_filename,
            current_dir,
        )
    }

    /// Creates a file browser dialog for exporting VICE `.lbl` labels.
    #[must_use]
    pub fn new_export_labels(initial_filename: Option<String>, current_dir: PathBuf) -> Self {
        Self::new_with_mode(FileBrowserMode::ExportLabels, initial_filename, current_dir)
    }

    /// Reloads the filtered directory entries for `self.current_dir`.
    pub fn refresh_files(&mut self) {
        self.files = utils::list_files(&self.current_dir, &self.filter_extensions);

        if let Some(parent) = self.current_dir.parent() {
            self.files.insert(0, parent.to_path_buf());
        }

        if self.selected_index >= self.files.len() {
            self.selected_index = 0;
        }
    }

    /// Moves selection to the next entry, wrapping around to index `0`.
    pub fn next(&mut self) {
        if !self.files.is_empty() {
            self.selected_index = (self.selected_index + 1) % self.files.len();
        }
    }

    /// Moves selection to the previous entry, wrapping around to the last entry.
    pub fn previous(&mut self) {
        if !self.files.is_empty() {
            if self.selected_index == 0 {
                self.selected_index = self.files.len() - 1;
            } else {
                self.selected_index -= 1;
            }
        }
    }

    /// Moves selection up by 10 entries.
    pub fn page_up(&mut self) {
        self.selected_index = self.selected_index.saturating_sub(10);
    }

    /// Moves selection down by 10 entries, clamped to the last entry.
    pub fn page_down(&mut self) {
        if !self.files.is_empty() {
            self.selected_index = (self.selected_index + 10).min(self.files.len() - 1);
        }
    }

    /// Resolves `filename` inside `self.current_dir`, appending the mode's target extension
    /// unless `filename` already ends with that extension (preserving dotted stems such as `c64_mule.dali`).
    #[must_use]
    pub fn resolve_target_path(&self, filename: &str) -> PathBuf {
        let Some(ext) = self.mode.target_extension() else {
            return self.current_dir.join(filename);
        };
        let has_ext = Path::new(filename)
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case(ext));
        if has_ext {
            self.current_dir.join(filename)
        } else {
            self.current_dir.join(format!("{filename}.{ext}"))
        }
    }

    fn format_directory_items(&self) -> Vec<ListItem<'static>> {
        let parent_path = self.current_dir.parent();
        self.files
            .iter()
            .map(|path| {
                let name = if parent_path.is_some_and(|parent| path == parent) {
                    "..".to_string()
                } else {
                    let raw_name = path.file_name().unwrap_or_default().to_string_lossy();
                    let name = widget::sanitize_terminal_text(&raw_name);
                    if path.is_dir() {
                        format!("{name}/")
                    } else {
                        name.into_owned()
                    }
                };
                ListItem::new(name)
            })
            .collect()
    }

    fn render_background(
        &self,
        f: &mut Frame,
        area: Rect,
        _app_state: &AppState,
        ui_state: &mut UIState,
    ) {
        let theme = &ui_state.theme;
        let block = widget::create_dialog_block(self.mode.dialog_title(), theme);

        if !self.mode.is_save_or_export() {
            let area = utils::centered_rect_adaptive(60, 64, 50, 14, area);
            ui_state.active_dialog_area = area;
            self.dialog_area.set(area);
            self.filename_area.set(Rect::default());
            f.render_widget(Clear, area);

            let inner = block.inner(area);
            f.render_widget(block, area);

            let layout = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Length(1),
                    Constraint::Fill(1),
                    Constraint::Length(1),
                ])
                .split(inner);

            let dir_display = widget::abbreviate_home(&self.current_dir);
            let dir_header = Paragraph::new(format!(
                " Dir: {}",
                widget::sanitize_terminal_text(&dir_display)
            ))
            .style(
                Style::default()
                    .fg(theme.highlight_fg)
                    .add_modifier(Modifier::BOLD),
            );
            f.render_widget(dir_header, layout[0]);

            self.list_area.set(layout[1]);
            let items = self.format_directory_items();
            let list = List::new(items)
                .highlight_style(
                    Style::default()
                        .bg(theme.menu_selected_bg)
                        .fg(theme.menu_selected_fg)
                        .add_modifier(Modifier::BOLD),
                )
                .highlight_symbol(">> ");

            let mut state = self.list_state.borrow_mut();
            state.select(Some(self.selected_index));
            f.render_stateful_widget(list, layout[1], &mut state);

            let footer =
                Paragraph::new(" ↑↓/jk: move │ Enter: open │ Backspace: parent │ Esc: cancel")
                    .style(Style::default().fg(theme.comment));
            f.render_widget(footer, layout[2]);
            return;
        }

        let area = utils::centered_rect_adaptive(60, 40, 60, 18, area);
        ui_state.active_dialog_area = area;
        self.dialog_area.set(area);
        f.render_widget(Clear, area);

        f.render_widget(block.clone(), area);
        let inner = block.inner(area);

        let dialog_layout = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Fill(1),
                Constraint::Length(1),
                Constraint::Length(3),
            ])
            .split(inner);

        let items = self.format_directory_items();
        let dir_display = widget::abbreviate_home(&self.current_dir);
        let list_block = Block::default()
            .title(format!(
                " Directory: {} ",
                widget::sanitize_terminal_text(&dir_display)
            ))
            .borders(Borders::ALL)
            .border_style(if self.focus == FileBrowserFocus::DirectoryList {
                Style::default().fg(theme.menu_selected_bg)
            } else {
                Style::default().fg(Color::DarkGray)
            });

        self.list_area.set(list_block.inner(dialog_layout[0]));

        let list = List::new(items)
            .block(list_block)
            .highlight_style(if self.focus == FileBrowserFocus::DirectoryList {
                Style::default()
                    .bg(theme.menu_selected_bg)
                    .fg(theme.menu_selected_fg)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::DarkGray)
            })
            .highlight_symbol(if self.focus == FileBrowserFocus::DirectoryList {
                ">> "
            } else {
                "   "
            });

        let mut state = self.list_state.borrow_mut();
        state.select(Some(self.selected_index));
        f.render_stateful_widget(list, dialog_layout[0], &mut state);

        let input_block = Block::default()
            .title(" Filename ")
            .borders(Borders::ALL)
            .border_style(if self.focus == FileBrowserFocus::Filename {
                Style::default().fg(theme.menu_selected_bg)
            } else {
                Style::default().fg(Color::DarkGray)
            });

        let input_inner = input_block.inner(dialog_layout[2]);
        self.filename_area.set(dialog_layout[2]);
        f.render_widget(input_block, dialog_layout[2]);

        let ext = self.mode.target_extension().unwrap_or("");
        let ext_text = format!(".{ext}");
        let suffix_width = (ext_text.len() + 1) as u16;

        let input_layout = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Fill(1), Constraint::Length(suffix_width)])
            .split(input_inner);

        let mut textarea = self.textarea.clone();
        let style = Style::default()
            .fg(if self.focus == FileBrowserFocus::Filename {
                theme.menu_selected_fg
            } else {
                Color::Reset
            })
            .add_modifier(Modifier::BOLD);
        textarea.set_style(style);

        if self.focus == FileBrowserFocus::Filename {
            textarea.set_cursor_style(Style::default().add_modifier(Modifier::REVERSED));
        } else {
            textarea.set_cursor_style(Style::default().fg(theme.dialog_fg));
        }
        textarea.set_cursor_line_style(Style::default());

        f.render_widget(&textarea, input_layout[0]);

        let extension = Paragraph::new(ext_text).style(Style::default().fg(Color::Gray));
        f.render_widget(extension, input_layout[1]);
    }

    fn execute_save_or_export(
        &mut self,
        app_state: &mut AppState,
        ui_state: &mut UIState,
    ) -> WidgetResult {
        let filename = self.textarea.lines().join("").trim().to_string();
        let path = self.resolve_target_path(&filename);

        match self.mode {
            FileBrowserMode::SaveProject => {
                let saved_filename = path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_string();

                ui_state.sync_tui_to_core();
                let ctx = navigation::create_save_context(app_state, &ui_state.core);
                let old_project_path = app_state.project_path.replace(path.clone());

                match app_state.save_project(ctx, GlobalConfigUpdate::Update) {
                    Ok(outcome) => {
                        app_state.project_path = Some(path);
                        app_state.last_save_as_filename = Some(filename);
                        ui_state.set_status_message(outcome.format_saved_message(&saved_filename));
                        WidgetResult::Close
                    }
                    Err(e) => {
                        app_state.project_path = old_project_path;
                        ui_state.set_status_message(format!("Error saving: {e}"));
                        WidgetResult::Handled
                    }
                }
            }
            FileBrowserMode::Export(format) => {
                let res = match format {
                    ExportFormat::Asm => exporter::export_asm(app_state, &path),
                    ExportFormat::Html => exporter::export_html(app_state, &path),
                };
                if let Err(e) = res {
                    ui_state.set_status_message(format!("Error exporting: {e}"));
                    WidgetResult::Handled
                } else {
                    match format {
                        ExportFormat::Asm => {
                            app_state.export_asm_path = Some(path.clone());
                            app_state.last_export_asm_filename = Some(filename);
                        }
                        ExportFormat::Html => {
                            app_state.export_html_path = Some(path.clone());
                            app_state.last_export_html_filename = Some(filename);
                        }
                    }
                    let saved_filename = path.file_name().unwrap_or_default().to_string_lossy();
                    ui_state.set_status_message(format!("Exported: {saved_filename}"));
                    WidgetResult::Close
                }
            }
            FileBrowserMode::ExportLabels => match app_state.export_vice_labels(path) {
                Ok(msg) => {
                    app_state.last_export_labels_filename = Some(filename);
                    ui_state.set_status_message(msg);
                    WidgetResult::Close
                }
                Err(e) => {
                    ui_state.set_status_message(format!("Error exporting labels: {e}"));
                    WidgetResult::Handled
                }
            },
            FileBrowserMode::OpenProjectOrFile | FileBrowserMode::ImportViceLabels => {
                WidgetResult::Handled
            }
        }
    }

    fn activate_selected_directory_item(
        &mut self,
        app_state: &mut AppState,
        ui_state: &mut UIState,
    ) -> WidgetResult {
        let Some(selected_path) = self.files.get(self.selected_index).cloned() else {
            return WidgetResult::Handled;
        };
        if selected_path.is_dir() {
            self.history.push(self.current_dir.clone());
            self.current_dir = normalize_dir_path(&selected_path);
            self.refresh_files();
            self.selected_index = 0;
            ui_state
                .file_dialog_current_dir
                .clone_from(&self.current_dir);
            WidgetResult::Handled
        } else if let Some(target_ext) = self.mode.target_extension() {
            if let Some(name) = selected_path.file_name() {
                let name_str = name.to_string_lossy();
                let stem = match name_str.rsplit_once('.') {
                    Some((prefix, ext))
                        if !prefix.is_empty() && ext.eq_ignore_ascii_case(target_ext) =>
                    {
                        prefix
                    }
                    _ => &name_str,
                };
                self.textarea = TextArea::default();
                self.textarea.insert_str(stem);
                self.textarea.move_cursor(CursorMove::End);
                self.focus = FileBrowserFocus::Filename;
            }
            WidgetResult::Handled
        } else {
            self.execute_open_file(selected_path, app_state, ui_state)
        }
    }

    fn go_to_parent_or_history(&mut self, ui_state: &mut UIState) {
        let target_dir = self
            .history
            .pop()
            .or_else(|| self.current_dir.parent().map(Path::to_path_buf));
        if let Some(prev_dir) = target_dir {
            self.current_dir = prev_dir;
            self.refresh_files();
            self.selected_index = 0;
            ui_state
                .file_dialog_current_dir
                .clone_from(&self.current_dir);
        }
    }

    fn execute_open_file(
        &self,
        selected_path: PathBuf,
        app_state: &mut AppState,
        ui_state: &mut UIState,
    ) -> WidgetResult {
        if self.mode == FileBrowserMode::ImportViceLabels {
            return if let Err(e) = app_state.import_vice_labels(selected_path.clone()) {
                ui_state.set_status_message(format!("Error importing labels: {e}"));
                WidgetResult::Handled
            } else {
                let filename = selected_path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_string();
                app_state.last_import_labels_path = Some(selected_path);
                ui_state.set_status_message(format!("Imported: {filename}"));
                WidgetResult::Close
            };
        }

        match Self::open_file_or_container(selected_path, app_state, ui_state) {
            Ok(()) => WidgetResult::Close,
            Err(msg) => {
                ui_state.set_status_message(msg);
                WidgetResult::Handled
            }
        }
    }

    /// Opens `selected_path` either by pushing [`CrtBankPickerDialog`] or [`ContainerPickerDialog`]
    /// for multi-entry containers (`.crt`, `.t64`, `.d64`, `.d71`, `.d81`), or by loading the
    /// file directly into [`AppState`].
    pub(crate) fn open_file_or_container(
        selected_path: PathBuf,
        app_state: &mut AppState,
        ui_state: &mut UIState,
    ) -> Result<(), String> {
        if selected_path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("crt"))
        {
            let crt_data =
                fs::read(&selected_path).map_err(|e| format!("Error reading file: {e}"))?;
            let loaded_data = match crt::parse_crt_or_prg_cartridge(&crt_data)
                .map_err(|e| format!("Error parsing CRT: {e}"))?
            {
                CartridgeLoadSource::ViceCrt(crt_header) => {
                    let views = crt::build_cartridge_views(&crt_header);
                    // Multi-view `.crt` images open the bank picker; single-view (or merged
                    // split 16/32 KiB) images bypass the picker so `ImportContextDialog` opens directly.
                    if views.len() > 1 {
                        ui_state.push_dialog(Box::new(CrtBankPickerDialog::new(
                            crt_header,
                            views,
                            selected_path,
                        )));
                        return Ok(());
                    }

                    let Some(boot_view) = crt::select_boot_view(&views) else {
                        return Err("CRT file produced no loadable cartridge views".to_string());
                    };
                    app_state.load_cartridge_view(boot_view, Some(selected_path.clone()))
                }
                CartridgeLoadSource::PrgCartridge(view) => {
                    app_state.load_cartridge_view(&view, Some(selected_path.clone()))
                }
            }
            .map_err(|e| format!("Error loading CRT: {e}"))?;
            let filename = selected_path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy();
            ui_state.set_status_message(format!("Loaded: {filename}"));
            ui_state.restore_session(&loaded_data, app_state);
            return Ok(());
        }

        if selected_path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("t64"))
        {
            let tape_data =
                fs::read(&selected_path).map_err(|e| format!("Error reading file: {e}"))?;
            let files = t64::parse_t64_directory(&tape_data)
                .map_err(|e| format!("Error parsing T64: {e}"))?;
            if files.is_empty() {
                return Err("No files in T64 image".to_string());
            }

            ui_state.push_dialog(Box::new(ContainerPickerDialog::new_t64(
                files,
                tape_data,
                selected_path,
            )));
            return Ok(());
        }

        if selected_path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| {
                e.eq_ignore_ascii_case("d64")
                    || e.eq_ignore_ascii_case("d71")
                    || e.eq_ignore_ascii_case("d81")
            })
        {
            let disk_data =
                fs::read(&selected_path).map_err(|e| format!("Error reading file: {e}"))?;
            let files = d64::parse_d64_directory(&disk_data)
                .map_err(|e| format!("Error parsing D64/D71: {e}"))?;
            let prg_files: Vec<_> = files
                .into_iter()
                .filter(|f| f.file_type == FileType::PRG)
                .collect();

            if prg_files.is_empty() {
                return Err("No PRG files in disk image".to_string());
            }

            ui_state.push_dialog(Box::new(ContainerPickerDialog::new_d64(
                prg_files,
                disk_data,
                selected_path,
            )));
            return Ok(());
        }

        let loaded_data = app_state
            .load_file(selected_path.clone())
            .map_err(|e| format!("Error loading file: {e}"))?;
        let filename = selected_path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy();
        ui_state.set_status_message(format!("Loaded: {filename}"));
        ui_state.restore_session(&loaded_data, app_state);
        Ok(())
    }
}

impl Widget for FileBrowserDialog {
    fn render(&self, f: &mut Frame, area: Rect, app_state: &AppState, ui_state: &mut UIState) {
        if let Some(sub) = &self.sub_dialog {
            self.render_background(f, area, app_state, ui_state);
            sub.render(f, area, app_state, ui_state);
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
        if let Some(sub) = &mut self.sub_dialog {
            let res = sub.handle_input(key, app_state, ui_state);
            match res {
                WidgetResult::Close => {
                    self.sub_dialog = None;
                    return WidgetResult::Handled;
                }
                WidgetResult::Action(action) => {
                    self.sub_dialog = None;
                    if self.mode.matches_confirmed_action(&action) {
                        return self.execute_save_or_export(app_state, ui_state);
                    }
                    return WidgetResult::Action(action);
                }
                WidgetResult::Handled => return WidgetResult::Handled,
                WidgetResult::Ignored => return WidgetResult::Ignored,
            }
        }

        if key.code == KeyCode::Esc {
            ui_state.set_status_message("Ready");
            return WidgetResult::Close;
        }

        if key.code == KeyCode::Tab && self.mode.is_save_or_export() {
            self.focus = match self.focus {
                FileBrowserFocus::Filename => FileBrowserFocus::DirectoryList,
                FileBrowserFocus::DirectoryList => FileBrowserFocus::Filename,
            };
            return WidgetResult::Handled;
        }

        match self.focus {
            FileBrowserFocus::DirectoryList => match key.code {
                KeyCode::Down | KeyCode::Char('j') if key.modifiers.is_empty() => {
                    self.next();
                    WidgetResult::Handled
                }
                KeyCode::Up | KeyCode::Char('k') if key.modifiers.is_empty() => {
                    self.previous();
                    WidgetResult::Handled
                }
                KeyCode::Home => {
                    self.selected_index = 0;
                    WidgetResult::Handled
                }
                KeyCode::End => {
                    self.selected_index = self.files.len().saturating_sub(1);
                    WidgetResult::Handled
                }
                KeyCode::PageUp => {
                    self.page_up();
                    WidgetResult::Handled
                }
                KeyCode::PageDown => {
                    self.page_down();
                    WidgetResult::Handled
                }
                KeyCode::Char('u') if key.modifiers == KeyModifiers::CONTROL => {
                    self.page_up();
                    WidgetResult::Handled
                }
                KeyCode::Char('d') if key.modifiers == KeyModifiers::CONTROL => {
                    self.page_down();
                    WidgetResult::Handled
                }
                KeyCode::Backspace => {
                    self.go_to_parent_or_history(ui_state);
                    WidgetResult::Handled
                }
                KeyCode::Enter => self.activate_selected_directory_item(app_state, ui_state),
                _ => WidgetResult::Handled,
            },
            FileBrowserFocus::Filename => {
                if key.code == KeyCode::Enter {
                    let filename = self.textarea.lines().join("").trim().to_string();
                    if filename.is_empty() {
                        WidgetResult::Handled
                    } else {
                        let path = self.resolve_target_path(&filename);
                        if path.exists()
                            && let Some(action) = self.mode.confirm_action()
                        {
                            self.sub_dialog = Some(Box::new(ConfirmationDialog::new(
                                "File Exists",
                                format!("Are you sure you want to overwrite '{filename}'?"),
                                action,
                            )));
                            WidgetResult::Handled
                        } else {
                            self.execute_save_or_export(app_state, ui_state)
                        }
                    }
                } else {
                    widget::single_line_textarea_input(&mut self.textarea, key);
                    WidgetResult::Handled
                }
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
                    return WidgetResult::Handled;
                }
                WidgetResult::Action(action) => {
                    self.sub_dialog = None;
                    if self.mode.matches_confirmed_action(&action) {
                        return self.execute_save_or_export(app_state, ui_state);
                    }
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
                if widget::rect_contains(self.filename_area.get(), mouse.column, mouse.row) {
                    self.focus = FileBrowserFocus::Filename;
                    return WidgetResult::Handled;
                }
                let list_area = self.list_area.get();
                if widget::rect_contains(list_area, mouse.column, mouse.row) {
                    let rel_row = usize::from(mouse.row.saturating_sub(list_area.y));
                    let clicked_idx = self.list_state.borrow().offset().saturating_add(rel_row);
                    if clicked_idx < self.files.len() {
                        let already_selected = self.focus == FileBrowserFocus::DirectoryList
                            && self.selected_index == clicked_idx;
                        self.focus = FileBrowserFocus::DirectoryList;
                        self.selected_index = clicked_idx;
                        if already_selected {
                            return self.activate_selected_directory_item(app_state, ui_state);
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
    use crate::state::Addr;
    use crate::theme::Theme;
    use std::process;

    #[test]
    fn test_initialization_modes() {
        let current_dir = env::current_dir().unwrap_or_default();
        let save = FileBrowserDialog::new_save_project(None, current_dir.clone());
        assert_eq!(save.current_dir, current_dir);
        assert_eq!(save.focus, FileBrowserFocus::Filename);
        assert_eq!(save.selected_index, 0);
        assert!(save.sub_dialog.is_none());

        let open = FileBrowserDialog::new_open(current_dir);
        assert_eq!(open.focus, FileBrowserFocus::DirectoryList);
    }

    #[test]
    fn test_next_previous_and_page_navigation() {
        let mut dialog =
            FileBrowserDialog::new_save_project(None, env::current_dir().unwrap_or_default());
        dialog.files = vec![PathBuf::from("a"), PathBuf::from("b"), PathBuf::from("c")];
        dialog.selected_index = 0;

        dialog.next();
        assert_eq!(dialog.selected_index, 1);
        dialog.next();
        assert_eq!(dialog.selected_index, 2);
        dialog.next();
        assert_eq!(dialog.selected_index, 0);

        dialog.previous();
        assert_eq!(dialog.selected_index, 2);
        dialog.previous();
        assert_eq!(dialog.selected_index, 1);

        dialog.files = (0..25)
            .map(|i| PathBuf::from(format!("file_{i}")))
            .collect();
        dialog.selected_index = 0;
        dialog.page_down();
        assert_eq!(dialog.selected_index, 10);
        dialog.page_down();
        assert_eq!(dialog.selected_index, 20);
        dialog.page_down();
        assert_eq!(dialog.selected_index, 24);
        dialog.page_up();
        assert_eq!(dialog.selected_index, 14);
    }

    #[test]
    fn test_resolve_target_path_preserves_dotted_stem_all_modes() {
        let dir = env::temp_dir().join("r2000_fb_resolve_test");

        let save = FileBrowserDialog::new_save_project(None, dir.clone());
        assert_eq!(
            save.resolve_target_path("c64_mule.dali"),
            dir.join("c64_mule.dali.regen2000proj")
        );
        assert_eq!(
            save.resolve_target_path("c64_mule.dali.regen2000proj"),
            dir.join("c64_mule.dali.regen2000proj")
        );

        let asm = FileBrowserDialog::new_export(None, ExportFormat::Asm, dir.clone());
        assert_eq!(
            asm.resolve_target_path("c64_mule.dali"),
            dir.join("c64_mule.dali.asm")
        );
        assert_eq!(
            asm.resolve_target_path("c64_mule.dali.asm"),
            dir.join("c64_mule.dali.asm")
        );

        let html = FileBrowserDialog::new_export(None, ExportFormat::Html, dir.clone());
        assert_eq!(
            html.resolve_target_path("c64_mule.dali"),
            dir.join("c64_mule.dali.html")
        );

        let lbl = FileBrowserDialog::new_export_labels(None, dir.clone());
        assert_eq!(
            lbl.resolve_target_path("c64_mule.dali"),
            dir.join("c64_mule.dali.lbl")
        );
        assert_eq!(
            lbl.resolve_target_path("c64_mule.dali.lbl"),
            dir.join("c64_mule.dali.lbl")
        );
    }

    #[test]
    fn test_select_existing_file_strips_only_target_extension() {
        let dir = env::temp_dir().join("r2000_fb_select_test");
        let mut app_state = AppState::new();
        let mut ui_state = UIState::new(Theme::default());

        for (mut dialog, file_name) in [
            (
                FileBrowserDialog::new_save_project(None, dir.clone()),
                "c64_mule.dali.regen2000proj",
            ),
            (
                FileBrowserDialog::new_export(None, ExportFormat::Asm, dir.clone()),
                "c64_mule.dali.asm",
            ),
            (
                FileBrowserDialog::new_export_labels(None, dir.clone()),
                "c64_mule.dali.lbl",
            ),
        ] {
            dialog.files = vec![dir.join(file_name)];
            dialog.selected_index = 0;
            dialog.focus = FileBrowserFocus::DirectoryList;
            dialog.handle_input(
                KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
                &mut app_state,
                &mut ui_state,
            );
            assert_eq!(dialog.textarea.lines().join(""), "c64_mule.dali");
            assert_eq!(dialog.focus, FileBrowserFocus::Filename);
        }
    }

    #[test]
    fn test_execute_save_and_export_with_dotted_stem_and_overwrite_confirmation() {
        let temp_dir = env::temp_dir().join(format!("r2000_file_browser_test_{}", process::id()));
        let _ = fs::remove_dir_all(&temp_dir);
        fs::create_dir_all(&temp_dir).expect("creating temporary test directory should succeed");

        let mut app_state = AppState::new();
        app_state
            .load_binary(Addr(0x1000), vec![0xEA, 0x60])
            .expect("loading test binary at $1000 should succeed");
        let mut ui_state = UIState::new(Theme::default());

        // 1. SaveProject with dotted stem "c64_mule.dali" writes "c64_mule.dali.regen2000proj".
        let mut save_dialog = FileBrowserDialog::new_save_project(
            Some("c64_mule.dali".to_string()),
            temp_dir.clone(),
        );
        assert_eq!(
            save_dialog.handle_input(
                KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
                &mut app_state,
                &mut ui_state,
            ),
            WidgetResult::Close
        );
        let expected_proj = temp_dir.join("c64_mule.dali.regen2000proj");
        assert!(expected_proj.exists());
        assert_eq!(app_state.project_path.as_ref(), Some(&expected_proj));

        // 2. Pressing Enter again when the target file already exists opens ConfirmationDialog,
        // and confirming ('y') overwrites and closes.
        let mut overwrite_dialog = FileBrowserDialog::new_save_project(
            Some("c64_mule.dali".to_string()),
            temp_dir.clone(),
        );
        assert_eq!(
            overwrite_dialog.handle_input(
                KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
                &mut app_state,
                &mut ui_state,
            ),
            WidgetResult::Handled
        );
        assert!(overwrite_dialog.sub_dialog.is_some());
        assert_eq!(
            overwrite_dialog.handle_input(
                KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE),
                &mut app_state,
                &mut ui_state,
            ),
            WidgetResult::Close
        );

        // 3. Export ASM and Export Labels with dotted stem "c64_mule.dali".
        let mut asm_dialog = FileBrowserDialog::new_export(
            Some("c64_mule.dali".to_string()),
            ExportFormat::Asm,
            temp_dir.clone(),
        );
        assert_eq!(
            asm_dialog.handle_input(
                KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
                &mut app_state,
                &mut ui_state,
            ),
            WidgetResult::Close
        );
        assert!(temp_dir.join("c64_mule.dali.asm").exists());

        let mut lbl_dialog = FileBrowserDialog::new_export_labels(
            Some("c64_mule.dali".to_string()),
            temp_dir.clone(),
        );
        assert_eq!(
            lbl_dialog.handle_input(
                KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
                &mut app_state,
                &mut ui_state,
            ),
            WidgetResult::Close
        );
        assert!(temp_dir.join("c64_mule.dali.lbl").exists());

        let _ = fs::remove_dir_all(&temp_dir);
    }

    fn build_synthetic_crt_for_machine(
        signature: &[u8; 16],
        version: u16,
        hardware_type: u16,
        exrom: u8,
        game: u8,
        chips: &[(u16, u16, u16, &[u8])],
    ) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(signature);
        out.extend_from_slice(&0x0000_0040_u32.to_be_bytes());
        out.extend_from_slice(&version.to_be_bytes());
        out.extend_from_slice(&hardware_type.to_be_bytes());
        out.push(exrom);
        out.push(game);
        out.extend_from_slice(&[0u8; 6]);
        let mut name = [0u8; 32];
        name[..4].copy_from_slice(b"TEST");
        out.extend_from_slice(&name);

        for &(chip_type, bank, load_addr, data) in chips {
            let packet_len = u32::try_from(16 + data.len()).expect("CHIP packet fits in u32");
            let data_len = u16::try_from(data.len()).expect("CHIP data fits in u16");
            out.extend_from_slice(b"CHIP");
            out.extend_from_slice(&packet_len.to_be_bytes());
            out.extend_from_slice(&chip_type.to_be_bytes());
            out.extend_from_slice(&bank.to_be_bytes());
            out.extend_from_slice(&load_addr.to_be_bytes());
            out.extend_from_slice(&data_len.to_be_bytes());
            out.extend_from_slice(data);
        }
        out
    }

    fn build_synthetic_crt(
        hardware_type: u16,
        exrom: u8,
        game: u8,
        chips: &[(u16, u16, u16, &[u8])],
    ) -> Vec<u8> {
        build_synthetic_crt_for_machine(
            b"C64 CARTRIDGE   ",
            0x0100,
            hardware_type,
            exrom,
            game,
            chips,
        )
    }

    #[test]
    fn file_browser_single_view_crt_skips_picker_and_loads_view() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        use ratatui::buffer::Cell;
        use regenerator2000_core::parser::cartridge::ImportProfile;
        use regenerator2000_core::state::Addr;

        // 1. Real fixture: tests/6502/c64_frogger.crt
        let frogger_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/6502/c64_frogger.crt")
            .canonicalize()
            .expect("c64_frogger.crt fixture must exist");
        let mut app_state = AppState::new();
        let mut ui_state = UIState::new(Theme::default());

        FileBrowserDialog::open_file_or_container(frogger_path, &mut app_state, &mut ui_state)
            .expect("opening c64_frogger.crt should succeed");
        assert_eq!(app_state.origin(), Addr(0x8000));
        assert_eq!(app_state.raw_data.len(), 0x4000);
        assert_eq!(app_state.import_profile, ImportProfile::C64GenericCbm80);
        assert_eq!(app_state.entry_point, Some(Addr(0x8906)));

        let dialog = ui_state
            .active_dialog
            .take()
            .expect("ImportContextDialog must be pushed for single-view CRT");
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).expect("create test terminal");
        terminal
            .draw(|f| dialog.render(f, f.area(), &app_state, &mut ui_state))
            .expect("render ImportContextDialog");
        let rendered: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(Cell::symbol)
            .collect();
        assert!(
            rendered.contains("Import Context Setup"),
            "single-view CRT must skip CrtBankPickerDialog and open ImportContextDialog"
        );
        assert!(rendered.contains("Entry Point Address: $8906"));
        assert!(rendered.contains("[i] CBM80: Cold=$8906, Warm=$8906"));

        // 2. Synthetic 2-CHIP split KCS Power (.crt, ID 2) merges into 1 view and skips picker.
        let temp_dir = env::temp_dir().join(format!("r2000_fb_kcs_test_{}", process::id()));
        let _ = fs::remove_dir_all(&temp_dir);
        fs::create_dir_all(&temp_dir).expect("create temp test dir");
        let kcs_path = temp_dir.join("kcs_split.crt");

        let mut roml = vec![0xEA; 0x2000];
        roml[0..2].copy_from_slice(&0x8010_u16.to_le_bytes());
        roml[2..4].copy_from_slice(&0x8010_u16.to_le_bytes());
        roml[4..9].copy_from_slice(b"\xC3\xC2\xCD\x38\x30");
        roml[0x10] = 0x60;
        let romh = vec![0x60; 0x2000];
        let kcs_bytes =
            build_synthetic_crt(2, 0, 0, &[(0, 0, 0x8000, &roml), (0, 0, 0xA000, &romh)]);
        fs::write(&kcs_path, kcs_bytes).expect("write kcs_split.crt");

        let mut app_kcs = AppState::new();
        let mut ui_kcs = UIState::new(Theme::default());
        FileBrowserDialog::open_file_or_container(kcs_path, &mut app_kcs, &mut ui_kcs)
            .expect("opening merged 2-CHIP KCS Power CRT should succeed");
        assert_eq!(app_kcs.origin(), Addr(0x8000));
        assert_eq!(app_kcs.raw_data.len(), 0x4000);
        assert_eq!(app_kcs.import_profile, ImportProfile::C64GenericCbm80);
        assert_eq!(app_kcs.entry_point, Some(Addr(0x8010)));

        let kcs_dialog = ui_kcs
            .active_dialog
            .take()
            .expect("ImportContextDialog must be pushed for merged KCS Power CRT");
        terminal
            .draw(|f| kcs_dialog.render(f, f.area(), &app_kcs, &mut ui_kcs))
            .expect("render KCS ImportContextDialog");
        let kcs_rendered: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(Cell::symbol)
            .collect();
        assert!(kcs_rendered.contains("Import Context Setup"));
        assert!(!kcs_rendered.contains("Select Bank from"));

        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn file_browser_multi_view_crt_pushes_crt_bank_picker() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        use ratatui::buffer::Cell;

        let temp_dir = env::temp_dir().join(format!("r2000_fb_ef_test_{}", process::id()));
        let _ = fs::remove_dir_all(&temp_dir);
        fs::create_dir_all(&temp_dir).expect("create temp test dir");
        let ef_path = temp_dir.join("multi_ef.crt");

        let roml = vec![0xEA; 0x2000];
        let mut romh = vec![0x00; 0x2000];
        romh[0x0100] = 0x78;
        romh[0x0101] = 0x60;
        romh[0x1FFA..0x1FFC].copy_from_slice(&0xE200_u16.to_le_bytes());
        romh[0x1FFC..0x1FFE].copy_from_slice(&0xE100_u16.to_le_bytes());
        romh[0x1FFE..0x2000].copy_from_slice(&0xE300_u16.to_le_bytes());

        let ef_bytes = build_synthetic_crt(
            32,
            1,
            0,
            &[
                (2, 0, 0x8000, &roml),
                (2, 0, 0xA000, &romh),
                (2, 1, 0x8000, &roml),
                (2, 1, 0xA000, &roml),
            ],
        );
        fs::write(&ef_path, ef_bytes).expect("write multi_ef.crt");

        let mut app_state = AppState::new();
        let mut ui_state = UIState::new(Theme::default());
        FileBrowserDialog::open_file_or_container(ef_path, &mut app_state, &mut ui_state)
            .expect("opening multi-bank EasyFlash CRT should succeed");

        let dialog = ui_state
            .active_dialog
            .take()
            .expect("CrtBankPickerDialog must be pushed for multi-view CRT");
        let mut terminal = Terminal::new(TestBackend::new(100, 20)).expect("create test terminal");
        terminal
            .draw(|f| dialog.render(f, f.area(), &app_state, &mut ui_state))
            .expect("render CrtBankPickerDialog");
        let rendered: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(Cell::symbol)
            .collect();
        assert!(rendered.contains("Select Bank from multi_ef.crt [EasyFlash]"));
        assert!(rendered.contains("ROMH (Ultimax Boot)"));
        assert!(rendered.contains("[Boot]"));

        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn file_browser_opens_prg_headed_vic20_crt_directly_to_import_dialog() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        use ratatui::buffer::Cell;
        use regenerator2000_core::parser::cartridge::ImportProfile;
        use regenerator2000_core::state::{Addr, System};

        let omega_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/6502/vic20_omega_race_cart_generic_a000.crt")
            .canonicalize()
            .expect("vic20_omega_race_cart_generic_a000.crt fixture must exist");
        let mut app_state = AppState::new();
        let mut ui_state = UIState::new(Theme::default());

        FileBrowserDialog::open_file_or_container(omega_path, &mut app_state, &mut ui_state)
            .expect("opening PRG-headed VIC-20 CRT should succeed");
        assert_eq!(app_state.origin(), Addr(0xA000));
        assert_eq!(app_state.settings.system, System::Vic20);
        assert_eq!(app_state.import_profile, ImportProfile::Vic20A0Cbm);
        assert_eq!(app_state.entry_point, Some(Addr(0xA009)));

        let dialog = ui_state
            .active_dialog
            .take()
            .expect("ImportContextDialog must be pushed directly for PRG-headed VIC-20 CRT");
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).expect("create test terminal");
        terminal
            .draw(|f| dialog.render(f, f.area(), &app_state, &mut ui_state))
            .expect("render ImportContextDialog for Omega Race");
        let rendered: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(Cell::symbol)
            .collect();
        assert!(rendered.contains("Import Context Setup"));
        assert!(rendered.contains("System: < Commodore VIC-20 >"));
        assert!(rendered.contains("Format: < VIC-20 Cartridge (A0CBM) >"));
        assert!(rendered.contains("Origin Address: $A000"));
        assert!(rendered.contains("Entry Point Address: $A009"));
        assert!(rendered.contains("[i] A0CBM: Cold=$A009, Warm=$B48D"));
    }

    #[test]
    fn file_browser_non_c64_vic20_multi_view_c128_32k_and_corrupt_crt() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        use ratatui::buffer::Cell;
        use regenerator2000_core::parser::cartridge::ImportProfile;
        use regenerator2000_core::state::{Addr, System};

        let temp_dir = env::temp_dir().join(format!("r2000_fb_non_c64_test_{}", process::id()));
        let _ = fs::remove_dir_all(&temp_dir);
        fs::create_dir_all(&temp_dir).expect("create temp test dir");

        // 1. Multi-view VIC-20 ($6000 + $A000 A0CBM) pushes CrtBankPickerDialog.
        let vic_path = temp_dir.join("vic_multi.crt");
        let block3 = vec![0xEA; 0x2000];
        let mut block5 = vec![0xEA; 0x2000];
        block5[0..2].copy_from_slice(&0xA009_u16.to_le_bytes());
        block5[2..4].copy_from_slice(&0xB48D_u16.to_le_bytes());
        block5[4..9].copy_from_slice(b"\x41\x30\xC3\xC2\xCD");
        block5[9] = 0x60;
        let vic_bytes = build_synthetic_crt_for_machine(
            b"VIC20 CARTRIDGE ",
            0x0200,
            0,
            0,
            0,
            &[(0, 0, 0x6000, &block3), (0, 0, 0xA000, &block5)],
        );
        fs::write(&vic_path, vic_bytes).expect("write vic_multi.crt");

        let mut vic_app = AppState::new();
        let mut vic_ui = UIState::new(Theme::default());
        FileBrowserDialog::open_file_or_container(vic_path, &mut vic_app, &mut vic_ui)
            .expect("opening multi-view VIC-20 CRT should succeed");
        let vic_dialog = vic_ui
            .active_dialog
            .take()
            .expect("CrtBankPickerDialog must be pushed for multi-view VIC-20 CRT");
        let mut terminal = Terminal::new(TestBackend::new(100, 20)).expect("create test terminal");
        terminal
            .draw(|f| vic_dialog.render(f, f.area(), &vic_app, &mut vic_ui))
            .expect("render VIC-20 CrtBankPickerDialog");
        let vic_rendered: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(Cell::symbol)
            .collect();
        assert!(vic_rendered.contains("Select Bank from vic_multi.crt [Generic Cartridge ROM]"));
        assert!(vic_rendered.contains("Block 5 (A0CBM Boot)"));
        assert!(vic_rendered.contains("[Boot]"));

        // 2. Single-view 32K C128 ($8000 + $C000 merged) bypasses picker and loads directly.
        let c128_path = temp_dir.join("c128_32k.crt");
        let mut c128_lo = vec![0xEA; 0x4000];
        c128_lo[0..3].copy_from_slice(&[0x4C, 0x0A, 0x80]);
        c128_lo[3..6].copy_from_slice(&[0x60, 0xEA, 0xEA]);
        c128_lo[6] = 0x01;
        c128_lo[7..10].copy_from_slice(b"CBM");
        let c128_hi = vec![0xAA; 0x4000];
        let c128_bytes = build_synthetic_crt_for_machine(
            b"C128 CARTRIDGE  ",
            0x0200,
            0,
            0,
            0,
            &[(0, 0, 0x8000, &c128_lo), (0, 0, 0xC000, &c128_hi)],
        );
        fs::write(&c128_path, c128_bytes).expect("write c128_32k.crt");

        let mut c128_app = AppState::new();
        let mut c128_ui = UIState::new(Theme::default());
        FileBrowserDialog::open_file_or_container(c128_path, &mut c128_app, &mut c128_ui)
            .expect("opening merged 32K C128 CRT should succeed");
        assert_eq!(c128_app.origin(), Addr(0x8000));
        assert_eq!(c128_app.raw_data.len(), 0x8000);
        assert_eq!(c128_app.settings.system, System::C128);
        assert_eq!(c128_app.import_profile, ImportProfile::C128FunctionRom);

        let c128_dialog = c128_ui
            .active_dialog
            .take()
            .expect("ImportContextDialog must be pushed directly for single-view 32K C128 CRT");
        let mut import_term =
            Terminal::new(TestBackend::new(80, 24)).expect("create test terminal");
        import_term
            .draw(|f| c128_dialog.render(f, f.area(), &c128_app, &mut c128_ui))
            .expect("render C128 ImportContextDialog");
        let c128_rendered: String = import_term
            .backend()
            .buffer()
            .content()
            .iter()
            .map(Cell::symbol)
            .collect();
        assert!(c128_rendered.contains("Import Context Setup"));
        assert!(c128_rendered.contains("System: < Commodore 128 >"));
        assert!(c128_rendered.contains("Format: < C128 Function ROM (CBM) >"));

        // 3. Corrupt magicless `.crt` returns Err and leaves state untouched.
        let bad_path = temp_dir.join("corrupt_magicless.crt");
        fs::write(
            &bad_path,
            [
                0x00, 0xA0, 0xEA, 0xEA, 0xEA, 0xEA, 0xEA, 0xEA, 0xEA, 0xEA, 0xEA,
            ],
        )
        .expect("write corrupt_magicless.crt");
        let mut bad_app = AppState::new();
        let mut bad_ui = UIState::new(Theme::default());
        let err = FileBrowserDialog::open_file_or_container(bad_path, &mut bad_app, &mut bad_ui)
            .expect_err("magicless .crt must return Err");
        assert!(err.contains("Error parsing CRT:"));
        assert!(bad_app.raw_data.is_empty());
        assert!(bad_ui.active_dialog.is_none());

        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn test_file_browser_open_mode_dir_header_jk_parent_backspace_and_mouse() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        use ratatui::buffer::Cell;

        let temp_root = env::temp_dir().join(format!("r2000_fb_ux_test_{}", process::id()));
        let child_dir = temp_root.join("subdir");
        let _ = fs::remove_dir_all(&temp_root);
        fs::create_dir_all(&child_dir).expect("create child test directory");
        fs::write(child_dir.join("alpha.prg"), [0x01, 0x08, 0xEA]).expect("write alpha.prg");
        fs::write(child_dir.join("beta.prg"), [0x01, 0x08, 0x60]).expect("write beta.prg");

        let mut app_state = AppState::new();
        let mut ui_state = UIState::new(Theme::default());
        let mut dialog = FileBrowserDialog::new_open(child_dir);

        let mut terminal = Terminal::new(TestBackend::new(100, 24)).expect("create test terminal");
        terminal
            .draw(|f| dialog.render(f, f.area(), &app_state, &mut ui_state))
            .expect("render Open FileBrowserDialog");
        let rendered: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(Cell::symbol)
            .collect();
        assert!(
            rendered.contains("Dir:"),
            "Open mode must display current directory header: {rendered}"
        );
        assert!(
            rendered.contains("Backspace: parent"),
            "Open mode must display footer help: {rendered}"
        );

        // `j` / `k` / `End` / `Home` navigation
        assert_eq!(dialog.selected_index, 0);
        dialog.handle_input(
            KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.selected_index, 1);
        dialog.handle_input(
            KeyEvent::new(KeyCode::End, KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.selected_index, dialog.files.len() - 1);
        dialog.handle_input(
            KeyEvent::new(KeyCode::Home, KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.selected_index, 0);

        // Mouse scroll down / up updates selection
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
        assert_eq!(dialog.selected_index, 1);

        // Backspace navigates to parent directory even when history is empty
        assert!(dialog.history.is_empty());
        dialog.handle_input(
            KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.current_dir, temp_root);

        // Clicking outside dialog closes it
        let res = dialog.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: 0,
                row: 0,
                modifiers: KeyModifiers::NONE,
            },
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(res, WidgetResult::Close);

        let _ = fs::remove_dir_all(&temp_root);
    }

    #[test]
    fn file_browser_strips_escape_sequences_from_directory_entries() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let dir = env::temp_dir().join("r2000_fb_escape_test");
        let mut dialog = FileBrowserDialog::new_open(dir.clone());
        dialog.files = vec![dir.join("bad\x1b[31mfile.prg")];
        dialog.selected_index = 0;

        let items = dialog.format_directory_items();
        assert_eq!(items.len(), 1);

        let app_state = AppState::new();
        let mut ui_state = UIState::new(Theme::default());
        let backend = TestBackend::new(80, 20);
        let mut terminal = Terminal::new(backend).expect("create test terminal");
        terminal
            .draw(|f| dialog.render(f, Rect::new(0, 0, 80, 20), &app_state, &mut ui_state))
            .expect("draw file browser dialog");

        let buf = terminal.backend().buffer();
        let mut rendered = String::new();
        for y in 0..20 {
            for x in 0..80 {
                if let Some(cell) = buf.cell((x, y)) {
                    rendered.push_str(cell.symbol());
                }
            }
        }
        assert!(
            !rendered.chars().any(char::is_control),
            "file browser buffer must not contain control characters"
        );
        assert!(
            rendered.contains("bad[31mfile.prg"),
            "expected sanitized filename in rendered dialog:\n{rendered}"
        );
    }

    #[test]
    fn test_file_browser_mouse_click_filename_switches_focus() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut app_state = AppState::new();
        let mut ui_state = UIState::new(Theme::default());
        let mut dialog = FileBrowserDialog::new_save_project(
            Some("demo.regen2000proj".to_string()),
            env::temp_dir().join("r2000_fb_focus_test"),
        );
        dialog.focus = FileBrowserFocus::DirectoryList;

        let mut terminal = Terminal::new(TestBackend::new(80, 24)).expect("create test terminal");
        terminal
            .draw(|f| dialog.render(f, f.area(), &app_state, &mut ui_state))
            .expect("draw save FileBrowserDialog");

        let filename_area = dialog.filename_area.get();
        let res = dialog.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: filename_area.x + 1,
                row: filename_area.y + 1,
                modifiers: KeyModifiers::NONE,
            },
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(res, WidgetResult::Handled);
        assert_eq!(dialog.focus, FileBrowserFocus::Filename);
    }

    #[test]
    fn test_file_browser_open_includes_raw_files() {
        let dir = std::env::temp_dir().join(format!("r2000_fb_raw_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        fs::write(dir.join("dump.raw"), [0xEA; 4]).expect("write dump.raw");
        fs::write(dir.join("ignore.txt"), b"hi").expect("write ignore.txt");

        let dialog = FileBrowserDialog::new_open(dir.clone());
        let names: Vec<String> = dialog
            .files
            .iter()
            .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .collect();
        assert!(
            names.iter().any(|n| n == "dump.raw"),
            "Open File dialog must list .raw files, found: {names:?}"
        );
        assert!(
            !names.iter().any(|n| n == "ignore.txt"),
            "Open File dialog must filter out .txt files"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_normalize_dir_path_collapses_parent_and_cur_dir_components() {
        let root = env::temp_dir()
            .ancestors()
            .last()
            .expect("temp_dir must have a filesystem root")
            .to_path_buf();

        assert_eq!(
            normalize_dir_path(&root.join("a").join("b").join("c").join("..")),
            root.join("a").join("b")
        );
        assert_eq!(
            normalize_dir_path(&root.join("a").join("b").join("c").join("..").join("..")),
            root.join("a")
        );
        assert_eq!(
            normalize_dir_path(&root.join("a").join(".").join("b").join("..").join("c")),
            root.join("a").join("c")
        );
        assert_eq!(normalize_dir_path(&root.join("..")), root);
        assert_eq!(
            normalize_dir_path(&root.join("a").join("..").join("..")),
            root
        );
        assert_eq!(normalize_dir_path(&root), root);
    }

    #[test]
    fn test_enter_parent_dir_normalizes_path_without_stacking_dotdot() {
        let temp_root = env::temp_dir().join(format!("r2000_fb_parent_test_{}", process::id()));
        let nested_a = temp_root.join("level_a");
        let nested_b = nested_a.join("level_b");
        let _ = fs::remove_dir_all(&temp_root);
        fs::create_dir_all(&nested_b).expect("create nested test directories");

        let mut app_state = AppState::new();
        let mut ui_state = UIState::new(Theme::default());
        let mut dialog = FileBrowserDialog::new_open(nested_b.clone());

        assert_eq!(dialog.current_dir, nested_b);
        assert_eq!(
            dialog.files.first(),
            Some(&nested_a),
            "first entry must resolve directly to parent directory"
        );
        assert_eq!(
            dialog.format_directory_items()[0],
            ListItem::new(".."),
            "parent entry must display as '..'"
        );

        // Press Enter on `..` -> moves cleanly to `level_a` without `..` suffix
        dialog.handle_input(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.current_dir, nested_a);
        assert_eq!(ui_state.file_dialog_current_dir, nested_a);
        assert!(
            !dialog
                .current_dir
                .components()
                .any(|c| matches!(c, Component::ParentDir)),
            "current_dir must never contain '..' components: {:?}",
            dialog.current_dir
        );

        // Press Enter on `..` again -> moves cleanly to `temp_root`
        dialog.handle_input(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.current_dir, temp_root);
        assert_eq!(ui_state.file_dialog_current_dir, temp_root);
        assert!(
            !dialog
                .current_dir
                .components()
                .any(|c| matches!(c, Component::ParentDir)),
            "current_dir must never contain '..' components: {:?}",
            dialog.current_dir
        );

        // Opening directly at filesystem root must not expose a `..` entry
        let fs_root = temp_root
            .ancestors()
            .last()
            .expect("temp_root must have a filesystem root")
            .to_path_buf();
        let root_dialog = FileBrowserDialog::new_open(fs_root.clone());
        assert_eq!(root_dialog.current_dir, fs_root);
        assert!(
            root_dialog
                .format_directory_items()
                .first()
                .is_none_or(|item| item != &ListItem::new("..")),
            "root directory must not list a '..' parent entry"
        );

        let _ = fs::remove_dir_all(&temp_root);
    }

    #[test]
    fn test_new_import_vice_labels_does_not_select_parent_entry_on_name_collision() {
        let temp_root = env::temp_dir().join(format!("r2000_fb_lbl_parent_{}", process::id()));
        let parent_dir = temp_root.join("labels.lbl");
        let child_dir = parent_dir.join("sub");
        let _ = fs::remove_dir_all(&temp_root);
        fs::create_dir_all(&child_dir).expect("create test directories");
        let lbl_file = child_dir.join("labels.lbl");
        fs::write(&lbl_file, "al C:1000 .start\n").expect("write labels.lbl");

        let dialog =
            FileBrowserDialog::new_import_vice_labels(temp_root.clone(), Some(lbl_file.clone()));
        assert_eq!(dialog.current_dir, child_dir);
        assert_eq!(
            dialog.files.get(dialog.selected_index),
            Some(&lbl_file),
            "last_path selection must select the matching file, not the '..' parent entry"
        );

        // Bare filename `last_path` has an empty parent and must stay in `current_dir`,
        // and must not select a subdirectory that shares the `.lbl` filename.
        let subdir_collision = child_dir.join("dir_as_lbl.lbl");
        fs::create_dir_all(&subdir_collision).expect("create colliding subdirectory");
        let bare_dialog = FileBrowserDialog::new_import_vice_labels(
            child_dir.clone(),
            Some(PathBuf::from("dir_as_lbl.lbl")),
        );
        assert_eq!(bare_dialog.current_dir, child_dir);
        assert_ne!(
            bare_dialog.files.get(bare_dialog.selected_index),
            Some(&subdir_collision),
            "last_path selection must ignore directories sharing the filename"
        );

        let _ = fs::remove_dir_all(&temp_root);
    }
}
