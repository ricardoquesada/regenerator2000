//! Transient TUI-only view state, layout hit-test rectangles, and graphics caches.

use crate::events::DEFAULT_MCP_PORT;
use crate::state::{
    Addr, AppState, BlockItem, DocumentSettings, EntryAnalysisMode, LoadedProjectData,
    PROJECT_FORMAT_VERSION,
};
use crate::terminal_graphics::{self, TerminalImageProtocol};
use crate::theme::Theme;
use crate::ui::dialog_import_context::{ImportContextDialog, ImportContextDialogParams};
use crate::ui::navigable::AlignedGridRange;
use crate::ui::statusbar::StatusBarState;
use crate::ui::widget::{ClickTracker, Widget};
use crate::utils::{self, PetsciiGlyphSet};
use image::DynamicImage;
use ratatui::layout::Rect;
use ratatui::widgets::ListState;
use ratatui_image::picker::Picker;
use regenerator2000_core::disassembler::DisassemblyLine;
use regenerator2000_core::exporter::VerifyResult;
use regenerator2000_core::parser::cartridge::ImportProfile;
use std::borrow::Cow;
use std::collections::HashMap;
use std::env;
use std::ffi::OsStr;
use std::ops::{Deref, DerefMut};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

pub use crate::ui::menu::MenuState;
pub use regenerator2000_core::state::actions::AppAction;
// Re-export core enums so existing `crate::ui_state::ActivePane` etc. still work.
pub use regenerator2000_core::view_state::{
    ActivePane, CoreViewState, NavigationTarget, RightPane, ScreenRamMode,
};

/// Cache key identifying a decoded C64 bitmap and its Screen RAM configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BitmapCacheKey {
    /// Program load origin address.
    pub origin: usize,
    /// Base memory address of the 8 KB bitmap buffer.
    pub bitmap_address: usize,
    /// `true` for multicolor mode (`160x200`), `false` for high-res mode (`320x200`).
    pub multicolor_mode: bool,
    /// Base memory address of the 1 KB Screen RAM attribute block.
    pub screen_ram_address: usize,
}

/// Cached graphics protocol slot for `BitmapView`, paired with the key that produced it.
pub struct CachedBitmapProtocol {
    /// Key of the encoded bitmap image, or `None` when invalidated.
    pub key: Option<BitmapCacheKey>,
    /// Terminal image protocol instance reused across frames to avoid leaking GPU IDs.
    pub protocol: TerminalImageProtocol,
}

/// Cached live disassembly lines for `DebuggerView` keyed by base address and memory bytes.
#[derive(Debug, Clone)]
pub struct DebuggerDisasmCache {
    /// Start address of [`Self::live_bytes`].
    pub mem_start: u16,
    /// Snapshot of live VICE memory bytes from which [`Self::lines`] were disassembled.
    pub live_bytes: Vec<u8>,
    /// Disassembled instruction lines displayed in the live debugger panel.
    pub lines: Vec<DisassemblyLine>,
}

/// Compile-time Git metadata displayed in the About dialog.
///
/// Populated by the binary crate's `build.rs` (`vergen-gitcl`), or [`BuildInfo::UNKNOWN`] when
/// built without Git metadata (such as from a `crates.io` tarball or in unit tests).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuildInfo {
    /// Git commit SHA (or [`BuildInfo::UNKNOWN`] when unavailable).
    pub git_sha: &'static str,
    /// Git commit date (or [`BuildInfo::UNKNOWN`] when unavailable).
    pub git_commit_date: &'static str,
}

impl BuildInfo {
    /// Sentinel value used when compile-time Git metadata is unavailable.
    pub const UNKNOWN: &'static str = "unknown";

    /// Formats the commit metadata line for display in the About dialog, returning `None`
    /// when Git metadata was not available at build time (such as crates.io tarball installs).
    #[must_use]
    pub fn formatted_commit(&self) -> Option<String> {
        if self.git_sha.is_empty() || self.git_sha == Self::UNKNOWN {
            return None;
        }
        if self.git_commit_date.is_empty() || self.git_commit_date == Self::UNKNOWN {
            Some(format!("Commit: {}", self.git_sha))
        } else {
            Some(format!(
                "Commit: {} ({})",
                self.git_sha, self.git_commit_date
            ))
        }
    }
}

impl Default for BuildInfo {
    fn default() -> Self {
        Self {
            git_sha: Self::UNKNOWN,
            git_commit_date: Self::UNKNOWN,
        }
    }
}

/// Target line and sub-row of a plain left click inside the disassembly pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DisassemblyClickTarget {
    /// Target instruction line index of the click.
    pub cursor_index: usize,
    /// Visual sub-line index within `cursor_index`.
    pub sub_cursor_index: usize,
}

/// Pre-unpack dirty document snapshot authorized when the user confirms an unpack action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AuthorizedUnpackState {
    generation: u64,
    undo_pointer: usize,
    settings: DocumentSettings,
    origin: Addr,
    import_profile: ImportProfile,
    entry_point: Option<Addr>,
}

/// Generation token and cancellation flag returned by [`UIState::start_verify_run`].
#[must_use]
#[derive(Debug, Clone)]
pub struct VerifyRunHandle {
    /// Monotonic generation token identifying this verification run.
    pub generation: u64,
    /// Cooperative cancellation flag shared with the background verification thread.
    pub cancel: Arc<AtomicBool>,
}

/// Mutable transient TUI state wrapping [`CoreViewState`] via [`Deref`]/[`DerefMut`].
pub struct UIState {
    /// Frontend-agnostic state (cursors, selections, panes, modes).
    /// Accessible directly via `Deref`/`DerefMut`.
    pub core: CoreViewState,

    // --- TUI-only state below ---
    /// Currently visible modal dialog widget, if any.
    pub active_dialog: Option<Box<dyn Widget>>,
    /// FIFO queue of pending modal dialogs shown sequentially after [`Self::active_dialog`] closes.
    pub dialog_queue: Vec<Box<dyn Widget>>,
    /// Working directory currently displayed in the file browser dialog.
    pub file_dialog_current_dir: PathBuf,

    /// Top menu bar navigation and availability state.
    pub menu: MenuState,

    /// Ratatui selection state for the Blocks view list.
    pub blocks_list_state: ListState,
    /// Ratatui selection state for the Bookmarks dialog list.
    pub bookmarks_list_state: ListState,
    /// Ratatui selection state for the Open Recent Projects dialog list.
    pub recent_list_state: ListState,

    /// Set to `true` when the application event loop should exit.
    pub should_quit: bool,
    /// Bottom status bar text and transient highlight timer state.
    pub status_bar: StatusBarState,

    /// Decoded application logo image shown on the About dialog and empty welcome screen.
    pub logo: Option<DynamicImage>,
    /// Active graphics protocol picker.
    ///
    /// [`UIState::new`] initializes this field to a headless `Halfblocks` picker so tests avoid
    /// stdio I/O. Interactive startup replaces it with the probed terminal [`Picker`].
    pub picker: Option<Picker>,
    /// Detected terminal support for Unicode 13.0 *Symbols for Legacy Computing* glyphs.
    ///
    /// [`UIState::new`] defaults this to [`PetsciiGlyphSet::Unicode13`] so headless
    /// `TestBackend` tests remain deterministic regardless of the host terminal environment.
    /// Interactive startup populates it via
    /// [`detect_petscii_glyph_set`](crate::terminal_graphics::detect_petscii_glyph_set).
    pub detected_petscii_glyph_set: PetsciiGlyphSet,
    /// Cached [`TerminalImageProtocol`] slot for `AboutDialog`.
    ///
    /// Reusing this slot across `Help -> About` openings double-buffers the Kitty image ID pair
    /// (`id` / `id ^ 1`) while re-transmitting when `AboutDialog` opens (avoiding stale textures
    /// after `tmux` reattach or terminal eviction).
    pub about_logo_protocol: Option<TerminalImageProtocol>,
    /// `true` after the user dismisses the startup welcome logo.
    pub dismiss_logo: bool,
    /// Numeric prefix buffer accumulated for `[N]G` jump shortcuts.
    pub input_buffer: String,

    /// Active TUI color palette.
    pub theme: Theme,
    /// Compile-time Git commit metadata rendered by `AboutDialog`.
    pub build_info: BuildInfo,
    /// Local TCP port for the HTTP/SSE MCP server (configured via `--mcp-port`).
    pub mcp_port: u16,

    // Vim-like search
    /// `true` while incremental `/` vim search input is open in the status bar.
    pub vim_search_active: bool,
    /// Incremental search pattern typed during vim search.
    pub vim_search_input: String,

    /// Cached native `320x200` decoded bitmaps keyed by [`BitmapCacheKey`].
    pub bitmap_cache: HashMap<BitmapCacheKey, DynamicImage>,
    /// Cached [`TerminalImageProtocol`] slot for `BitmapView`.
    ///
    /// Reusing this slot double-buffers the Kitty image ID pair (`id` / `id ^ 1`) across bitmap,
    /// Screen RAM, theme, origin, and project-reload transitions without leaking GPU IDs.
    pub bitmap_protocol: Option<CachedBitmapProtocol>,

    /// Latest upstream release version string when a newer version is detected.
    pub new_version_available: Option<String>,

    /// Remaining timer ticks for flashing the debugger pause indicator.
    pub debugger_flash_remaining: u8,
    /// Cached live disassembly lines for `DebuggerView`.
    pub debugger_disasm_cache: Option<DebuggerDisasmCache>,
    /// Per-frame cached `BlockItem` list computed during `sync_views_before_render` and consumed by `BlocksView::render`.
    pub cached_blocks_items: Option<Vec<BlockItem>>,

    // Layout Areas for Mouse Interaction
    /// Rendered bounds of the top menu bar.
    pub menu_area: Rect,
    /// Rendered bounds of the main split workspace (excluding menu, minimap, and status bar).
    pub main_area: Rect,
    /// Rendered bounds of the bottom status bar.
    pub status_bar_area: Rect,
    /// Rendered bounds of the left disassembly pane.
    pub disassembly_area: Rect,
    /// Rendered bounds of the right auxiliary pane.
    pub right_pane_area: Rect,
    /// Rendered bounds of the active modal dialog for `[x]` close hit-testing.
    pub active_dialog_area: Rect,
    /// Rendered bounds of the top memory minimap bar.
    pub minimap_area: Rect,
    /// The rendered area of the textarea inside the line-comment dialog.
    /// Used to translate mouse clicks to textarea row/col coordinates.
    pub comment_textarea_area: Rect,

    /// Entry-point analysis mode carried from a pre-unpack `ImportContextDialog` into the
    /// post-unpack `ImportContextDialog` so the user's `[ ] Disassemble from Entry Point Address`
    /// toggle persists across unpacking.
    pub pending_unpack_entry_mode: Option<EntryAnalysisMode>,
    /// Monotonic generation token incremented whenever a new unpack starts or a new document
    /// replaces the active session so stale background unpack events are ignored.
    pub unpack_generation: u64,
    /// Pre-unpack state snapshot authorized when the user confirms starting an unpack on a
    /// dirty document, allowing completion only if no further edits occurred during unpacking.
    pub(crate) authorized_unpack: Option<AuthorizedUnpackState>,
    /// Monotonic generation token incremented whenever a new roundtrip verification starts or a
    /// new document replaces the active session so stale verification completions are ignored.
    pub verify_generation: u64,
    /// Results of the latest roundtrip verification run (`None` while running or not started).
    pub verify_results: Option<Vec<VerifyResult>>,
    /// Cooperative cancellation flag shared with any active background verification worker.
    pub(crate) verify_cancel: Option<Arc<AtomicBool>>,

    /// Last terminal window title emitted via `SetTitle` to avoid redundant escape writes.
    pub last_window_title: Option<String>,
    /// Last plain left click in the disassembly view for double-click tracking.
    pub last_disassembly_click: ClickTracker<DisassemblyClickTarget>,
}

// ---------------------------------------------------------------------------
// Deref to CoreViewState so `ui_state.cursor_index` keeps working unchanged
// ---------------------------------------------------------------------------

impl Deref for UIState {
    type Target = CoreViewState;
    fn deref(&self) -> &CoreViewState {
        &self.core
    }
}

impl DerefMut for UIState {
    fn deref_mut(&mut self) -> &mut CoreViewState {
        &mut self.core
    }
}

impl UIState {
    /// Creates transient UI state with a deterministic headless
    /// [`Halfblocks`](ratatui_image::picker::ProtocolType::Halfblocks) picker.
    ///
    /// Interactive callers overwrite `picker` with the result of
    /// [`probe_terminal_picker`](crate::terminal_graphics::probe_terminal_picker).
    #[must_use]
    pub fn new(theme: Theme) -> Self {
        Self {
            core: CoreViewState::new(),

            active_dialog: None,
            dialog_queue: Vec::new(),
            file_dialog_current_dir: env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),

            menu: MenuState::new(),
            blocks_list_state: ListState::default(),
            bookmarks_list_state: ListState::default(),
            recent_list_state: ListState::default(),
            should_quit: false,
            status_bar: StatusBarState::new(),
            logo: utils::load_logo(),
            // Avoid stdio probing here so headless `TestBackend` tests stay deterministic and fast.
            picker: Some(terminal_graphics::create_headless_picker()),
            detected_petscii_glyph_set: PetsciiGlyphSet::Unicode13,
            about_logo_protocol: None,
            dismiss_logo: false,
            input_buffer: String::new(),
            vim_search_active: false,
            vim_search_input: String::new(),
            bitmap_cache: HashMap::new(),
            bitmap_protocol: None,
            theme,
            build_info: BuildInfo::default(),
            mcp_port: DEFAULT_MCP_PORT,

            new_version_available: None,
            debugger_flash_remaining: 0,
            debugger_disasm_cache: None,
            cached_blocks_items: None,

            menu_area: Rect::default(),
            main_area: Rect::default(),
            status_bar_area: Rect::default(),
            disassembly_area: Rect::default(),
            right_pane_area: Rect::default(),
            active_dialog_area: Rect::default(),
            minimap_area: Rect::default(),
            comment_textarea_area: Rect::default(),
            pending_unpack_entry_mode: None,
            unpack_generation: 0,
            authorized_unpack: None,
            verify_generation: 0,
            verify_results: None,
            verify_cancel: None,
            last_window_title: None,
            last_disassembly_click: ClickTracker::new(),
        }
    }

    /// Shows `dialog` immediately if no modal is active, or queues it in [`Self::dialog_queue`].
    pub fn push_dialog(&mut self, dialog: Box<dyn Widget>) {
        if self.active_dialog.is_none() {
            // Clear any bounds recorded by a prior modal before the newly activated dialog renders.
            self.active_dialog_area = Rect::default();
            self.active_dialog = Some(dialog);
        } else {
            self.dialog_queue.push(dialog);
        }
    }

    /// Promotes the next queued dialog into `active_dialog` when no dialog is currently active.
    pub fn promote_next_dialog(&mut self) {
        if self.active_dialog.is_none() {
            // Drop stale modal bounds regardless of whether another queued dialog is promoted so
            // pre-render mouse `[x]` hit-testing cannot trigger before the next frame renders.
            self.active_dialog_area = Rect::default();
            if !self.dialog_queue.is_empty() {
                self.active_dialog = Some(self.dialog_queue.remove(0));
            }
        }
    }

    /// Updates both core status message and the TUI status bar display string.
    pub fn set_status_message(&mut self, message: impl Into<String>) {
        let msg = message.into();
        self.core.status_message = Some(msg.clone());
        self.status_bar.set_message(msg);
    }

    /// Synchronizes the TUI status bar with any message stored in `CoreViewState`.
    pub fn sync_status_message(&mut self) {
        if let Some(msg) = self.core.status_message.take() {
            self.status_bar.set_message(msg);
        }
    }

    /// Synchronizes TUI-managed widget state into `CoreViewState`.
    pub fn sync_tui_to_core(&mut self) {
        self.core.blocks_selected_index = self.blocks_list_state.selected();
    }

    /// Synchronizes `CoreViewState` fields into TUI-managed widget state.
    pub fn sync_core_to_tui(&mut self) {
        if let Some(idx) = self.core.blocks_selected_index {
            self.blocks_list_state.select(Some(idx));
        }
    }

    /// Resets the debugger flash counter and clears the live disassembly cache.
    pub fn clear_debugger_state(&mut self) {
        self.debugger_flash_remaining = 0;
        self.debugger_disasm_cache = None;
    }

    /// Infers the full terminal bounds from the recorded layout rectangles.
    /// Falls back to `u16::MAX` height when only `menu_area` is set, such as in unit tests.
    #[must_use]
    pub fn terminal_area(&self) -> Rect {
        let areas = [
            self.menu_area,
            self.minimap_area,
            self.main_area,
            self.status_bar_area,
        ];
        let width = areas
            .iter()
            .map(|r| r.x.saturating_add(r.width))
            .max()
            .unwrap_or(0);
        let known_bottom = areas
            .iter()
            .map(|r| r.y.saturating_add(r.height))
            .max()
            .unwrap_or(0);
        let height = if known_bottom > self.menu_area.y.saturating_add(1) {
            known_bottom
        } else {
            u16::MAX
        };
        Rect::new(0, 0, width, height)
    }

    /// Advances [`Self::unpack_generation`] and returns the new generation token.
    pub fn bump_unpack_generation(&mut self) -> u64 {
        self.unpack_generation = self.unpack_generation.wrapping_add(1);
        self.authorized_unpack = None;
        self.unpack_generation
    }

    /// Advances [`Self::verify_generation`], signals cancellation to any in-flight verification
    /// worker, clears cached verification results, and returns the new generation token.
    pub fn bump_verify_generation(&mut self) -> u64 {
        if let Some(cancel) = self.verify_cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        self.verify_generation = self.verify_generation.wrapping_add(1);
        self.verify_results = None;
        self.verify_generation
    }

    /// Starts a new verification generation and returns a [`VerifyRunHandle`] to pass into
    /// [`regenerator2000_core::exporter::run_verify_job_cancellable`].
    pub fn start_verify_run(&mut self) -> VerifyRunHandle {
        let generation = self.bump_verify_generation();
        let cancel = Arc::new(AtomicBool::new(false));
        self.verify_cancel = Some(Arc::clone(&cancel));
        VerifyRunHandle { generation, cancel }
    }

    /// Records the pre-unpack document snapshot authorized for `generation`.
    pub(crate) fn authorize_unpack_for_state(&mut self, generation: u64, app_state: &AppState) {
        self.authorized_unpack = Some(AuthorizedUnpackState {
            generation,
            undo_pointer: app_state.undo_stack.pointer(),
            settings: app_state.settings.clone(),
            origin: app_state.origin(),
            import_profile: app_state.import_profile,
            entry_point: app_state.entry_point,
        });
    }

    /// Consumes any unpack authorization for `generation` and returns `true` when `app_state`
    /// has not received additional edits since the unpack was authorized.
    #[must_use]
    pub(crate) fn take_unpack_dirty_authorized(
        &mut self,
        generation: u64,
        app_state: &AppState,
    ) -> bool {
        let Some(auth) = self.authorized_unpack.take() else {
            return false;
        };
        auth.generation == generation
            && auth.undo_pointer == app_state.undo_stack.pointer()
            && auth.settings == app_state.settings
            && auth.origin == app_state.origin()
            && auth.import_profile == app_state.import_profile
            && auth.entry_point == app_state.entry_point
    }

    /// Clears cached decoded bitmaps and marks any existing [`UIState::bitmap_protocol`] as
    /// stale (`None` key) so the next render re-encodes in place without leaking Kitty IDs.
    pub fn invalidate_bitmap_cache(&mut self) {
        self.bitmap_cache.clear();
        if let Some(cached) = &mut self.bitmap_protocol {
            cached.key = None;
        }
    }

    /// Resets transient UI state, clears all selections, and restores saved pane cursors from
    /// `loaded_data`.
    pub fn restore_session(&mut self, loaded_data: &LoadedProjectData, app_state: &AppState) {
        self.bump_unpack_generation();
        self.bump_verify_generation();
        self.invalidate_bitmap_cache();
        self.cached_blocks_items = None;
        self.pending_unpack_entry_mode = None;
        self.navigation_history.clear();
        self.active_pane = ActivePane::Disassembly;
        // Clear visual mode and all pane selection anchors.
        self.core.clear_all_selections();

        self.cursor_index = 0;
        self.scroll_index = 0;
        self.sub_cursor_index = 0;
        self.scroll_sub_index = 0;
        self.hex_cursor_index = 0;
        self.hex_col_cursor = 0;
        self.hex_scroll_index = 0;
        self.sprites_cursor_index = 0;
        self.sprites_scroll_index = 0;
        self.charset_cursor_index = 0;
        self.charset_scroll_row = 0;
        self.bitmap_cursor_index = 0;
        self.blocks_list_state.select(None);
        self.blocks_selected_index = None;

        let loaded_cursor = loaded_data.cursor_address;
        let loaded_hex_cursor = loaded_data.hex_dump_cursor_address;
        let loaded_sprites_cursor = loaded_data.sprites_cursor_address;
        let loaded_right_pane = &loaded_data.right_pane_visible;
        let loaded_charset_cursor = loaded_data.charset_cursor_address;

        self.sprite_multicolor_mode = loaded_data.sprite_multicolor_mode;
        self.charset_multicolor_mode = loaded_data.charset_multicolor_mode;
        self.bitmap_multicolor_mode = loaded_data.bitmap_multicolor_mode.unwrap_or(false);
        self.hexdump_view_mode = loaded_data.hexdump_view_mode;
        let cursor_idx = loaded_data
            .cursor_offset
            .and_then(|off| app_state.line_index_containing_offset(off))
            .or_else(|| {
                let initial_addr = loaded_cursor.unwrap_or_else(|| app_state.origin());
                app_state.line_index_for_address(initial_addr)
            });
        if let Some(idx) = cursor_idx {
            self.cursor_index = idx;
            // Also reset scroll and sub-cursor so it's visible at top
            self.scroll_index = idx;
            self.sub_cursor_index = 0;
            self.scroll_sub_index = 0;
        }

        // Update file dialog directory to the project/file location
        if let Some(path) = &app_state.project_path {
            if let Some(parent) = path.parent() {
                self.file_dialog_current_dir = parent.to_path_buf();
            }
        } else if let Some(path) = &app_state.file_path
            && let Some(parent) = path.parent()
        {
            // `parent` may be an empty path when the file was opened with a
            // bare filename (no directory component, e.g. `cargo run -- foo.prg`).
            // In that case fall back to the actual current working directory so
            // that `fs::read_dir` works and `..` is shown correctly.
            let resolved = if parent.as_os_str().is_empty() {
                env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
            } else {
                parent
                    .canonicalize()
                    .unwrap_or_else(|_| parent.to_path_buf())
            };
            self.file_dialog_current_dir = resolved;
        }

        // Restore Right Pane first so hex cursor restoration uses the correct
        // bytes_per_row (8 vs 16) based on the saved pane mode.
        if let Some(pane_str) = loaded_right_pane {
            match pane_str.as_str() {
                "HexDump" | "HexDump16" => self.right_pane = RightPane::HexDump16,
                "HexDump8" => self.right_pane = RightPane::HexDump8,
                "None" => self.right_pane = RightPane::None,
                "Sprites" | "Sprites2Col" => self.right_pane = RightPane::Sprites2Col,
                "Sprites1Col" => self.right_pane = RightPane::Sprites1Col,
                "Charset" | "Charset8Col" => self.right_pane = RightPane::Charset8Col,
                "Charset4Col" => self.right_pane = RightPane::Charset4Col,
                "Bitmap" => self.right_pane = RightPane::Bitmap,
                "Blocks" => self.right_pane = RightPane::Blocks,
                "Debugger" => self.right_pane = RightPane::Debugger,
                _ => {}
            }
        }

        if let Some(idx) = loaded_data.blocks_view_cursor
            && idx < app_state.blocks_view_items().len()
        {
            self.blocks_list_state.select(Some(idx));
            self.blocks_selected_index = Some(idx);
        }

        if !app_state.raw_data.is_empty() {
            let resolve_phys_cursor =
                |offset: Option<usize>, addr: Option<Addr>| -> Option<usize> {
                    offset
                        .map(|off| usize::from(app_state.address_map.physical_addr(off).0))
                        .or_else(|| addr.map(|a| usize::from(a.0)))
                };
            if let Some(hex_raw) =
                resolve_phys_cursor(loaded_data.hex_dump_cursor_offset, loaded_hex_cursor)
                && let Some(row) =
                    AlignedGridRange::hex_dump(app_state, self.right_pane).index_for_addr(hex_raw)
            {
                self.hex_cursor_index = row;
            }

            if let Some(sprites_raw) =
                resolve_phys_cursor(loaded_data.sprites_cursor_offset, loaded_sprites_cursor)
                && let Some(idx) = AlignedGridRange::sprites(app_state).index_for_addr(sprites_raw)
            {
                self.sprites_cursor_index = idx;
            }

            if let Some(charset_raw) =
                resolve_phys_cursor(loaded_data.charset_cursor_offset, loaded_charset_cursor)
                && let Some(idx) = AlignedGridRange::charset(app_state).index_for_addr(charset_raw)
            {
                self.charset_cursor_index = idx;
            }

            if let Some(bitmap_raw) = resolve_phys_cursor(
                loaded_data.bitmap_cursor_offset,
                loaded_data.bitmap_cursor_address,
            ) && let Some(idx) = AlignedGridRange::bitmap(app_state).index_for_addr(bitmap_raw)
            {
                self.bitmap_cursor_index = idx;
            }
        }

        // --- Centralized File Load hooks ---

        // Import Context Setup (Wizard for raw files)
        let ext = app_state
            .file_path
            .as_ref()
            .and_then(|p| p.extension())
            .and_then(|e| e.to_str())
            .unwrap_or("");

        if ext != "regen2000proj" {
            let detected_packer = loaded_data
                .detected_packer
                .as_deref()
                .or_else(|| app_state.file_info().packer_name);
            self.push_dialog(Box::new(ImportContextDialog::new(
                ImportContextDialogParams {
                    current_system: app_state.settings.system.as_str(),
                    current_origin: app_state.origin(),
                    suggested_entry: loaded_data.suggested_entry_point,
                    suggested_system: loaded_data.suggested_system.as_ref(),
                    entropy: loaded_data.entropy_warning,
                    packer_name: detected_packer,
                    suggested_import_profile: loaded_data.suggested_import_profile,
                    cartridge_hint: loaded_data.cartridge_hint.as_deref(),
                },
            )));
        } else if let Some(from_version) = loaded_data.migrated_from_version {
            let filename = app_state
                .project_path
                .as_ref()
                .and_then(|p| p.file_name())
                .map_or(Cow::Borrowed("project"), OsStr::to_string_lossy);
            self.set_status_message(format!(
                "Loaded v{from_version} project: {filename} (will back up before upgrading to v{PROJECT_FORMAT_VERSION} on save)"
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{Addr, AppState, BlockType, HexdumpViewMode, LoadedProjectData};
    use regenerator2000_core::parser::cartridge::ImportProfile;

    #[test]
    fn restore_session_resets_stale_selections_active_pane_and_out_of_bounds_cursors() {
        let mut app_state = AppState::new();
        app_state.set_origin(Addr(0x0800));
        app_state.raw_data = vec![0xEA; 128];
        app_state.block_types = vec![BlockType::Code; 128];
        app_state.file_path = Some(PathBuf::from("test.regen2000proj"));
        app_state.disassemble();

        let mut ui_state = UIState::new(Theme::default());
        ui_state.active_pane = ActivePane::Sprites;
        ui_state.is_visual_mode = true;
        ui_state.selection_start = Some(10);
        ui_state.hex_selection_start = Some(5);
        ui_state.hex_selection_start_col = 3;
        ui_state.sprites_selection_start = Some(3);
        ui_state.charset_selection_start = Some(7);
        ui_state.bitmap_selection_start = Some(1);
        ui_state.sprites_cursor_index = 99;
        ui_state.charset_cursor_index = 99;
        ui_state.bitmap_cursor_index = 99;
        ui_state.blocks_list_state.select(Some(99));
        ui_state.blocks_selected_index = Some(99);
        ui_state
            .navigation_history
            .push((ActivePane::Disassembly, NavigationTarget::Address(0x0800)));
        ui_state.pending_unpack_entry_mode = Some(EntryAnalysisMode::SkipEntryAnalysis);

        let loaded = LoadedProjectData {
            cursor_address: Some(Addr(0x0800)),
            cursor_offset: None,
            hex_dump_cursor_address: Some(Addr(0x0810)),
            hex_dump_cursor_offset: None,
            sprites_cursor_address: Some(Addr(0x9000)), // out of bounds for 128-byte binary at $0800
            sprites_cursor_offset: None,
            right_pane_visible: Some("Debugger".to_string()),
            charset_cursor_address: Some(Addr(0x0808)),
            charset_cursor_offset: None,
            bitmap_cursor_address: Some(Addr(0x6000)), // out of bounds
            bitmap_cursor_offset: None,
            sprite_multicolor_mode: true,
            charset_multicolor_mode: false,
            bitmap_multicolor_mode: Some(true),
            hexdump_view_mode: HexdumpViewMode::PETSCIIUnshifted,
            blocks_view_cursor: Some(50), // out of bounds (only 1 block)
            entropy_warning: None,
            suggested_entry_point: None,
            suggested_system: None,
            detected_packer: None,
            suggested_import_profile: ImportProfile::Standard,
            cartridge_hint: None,
            migrated_from_version: None,
        };

        ui_state.restore_session(&loaded, &app_state);

        assert_eq!(ui_state.active_pane, ActivePane::Disassembly);
        assert_eq!(ui_state.right_pane, RightPane::Debugger);
        assert!(!ui_state.is_visual_mode);
        assert!(ui_state.selection_start.is_none());
        assert!(ui_state.hex_selection_start.is_none());
        assert_eq!(ui_state.hex_selection_start_col, 0);
        assert!(ui_state.sprites_selection_start.is_none());
        assert!(ui_state.charset_selection_start.is_none());
        assert!(ui_state.bitmap_selection_start.is_none());
        assert!(ui_state.navigation_history.is_empty());

        assert_eq!(ui_state.hex_cursor_index, 1);
        assert_eq!(ui_state.charset_cursor_index, 1);
        assert_eq!(ui_state.sprites_cursor_index, 0);
        assert_eq!(ui_state.bitmap_cursor_index, 0);
        assert_eq!(ui_state.blocks_selected_index, None);
        assert_eq!(ui_state.blocks_list_state.selected(), None);
        assert_eq!(ui_state.pending_unpack_entry_mode, None);
    }
}
