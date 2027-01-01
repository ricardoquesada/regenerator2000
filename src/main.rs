//! Regenerator 2000 CLI and terminal UI entry point.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::panic))]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use anyhow::{Context, Result};
use clap::{CommandFactory, FromArgMatches, Parser};
use crossterm::event::{
    DisableMouseCapture, EnableMouseCapture, KeyboardEnhancementFlags, PopKeyboardEnhancementFlags,
    PushKeyboardEnhancementFlags,
};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, SetTitle, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use regenerator2000_core::config::SystemConfig;
use regenerator2000_core::parser::crt::{self, CartridgeLoadSource};
use regenerator2000_core::parser::d64::{self, D64FileEntry};
use regenerator2000_core::parser::t64::{self, T64Entry};
use regenerator2000_core::state::{AppState, Assembler, InitialLoad};
use regenerator2000_core::view_state::CoreViewState;
use regenerator2000_core::{Core, Result as CoreResult, assets, exporter, mcp};
use regenerator2000_tui::events::{self, AppEvent};
use regenerator2000_tui::terminal_graphics::{self, Picker};
use regenerator2000_tui::theme::Theme;
use regenerator2000_tui::theme_file;
use regenerator2000_tui::ui::dialog_container_picker::ContainerPickerDialog;
use regenerator2000_tui::ui::dialog_crt_picker::CrtBankPickerDialog;
use regenerator2000_tui::ui_state::{BuildInfo, UIState};
use reqwest::Client;
use serde_json::Value;
use simplelog::{Config, ConfigBuilder, LevelFilter, WriteLogger};
use std::cmp::Ordering;
use std::fs::{self, File};
use std::io;
use std::panic;
use std::path::{Path, PathBuf};
use std::process;
use std::sync::mpsc::{self, Sender};
use std::thread;
use std::time::Duration;
use tokio::runtime::Runtime;

/// Normalizes an optional `vergen-gitcl` compile-time variable into a displayable
/// string, falling back to [`BuildInfo::UNKNOWN`] when absent, empty, or idempotent.
#[must_use]
fn clean_vergen_env(value: Option<&'static str>) -> &'static str {
    match value {
        Some(v) if !v.is_empty() && v != "VERGEN_IDEMPOTENT_OUTPUT" => v,
        _ => BuildInfo::UNKNOWN,
    }
}

/// An interactive disassembler for the MOS 6502, focused on Commodore 8-bit computers.
#[derive(Parser)]
#[command(version)]
struct Cli {
    /// File to load (.prg, .sid, .crt, .t64, .d64, .d71, .d81, .vsf, .dis65, .bin, .raw, .regen2000proj)
    file: Option<String>,

    /// Import VICE labels from the specified file
    #[arg(long = "import-lbl", alias = "import_lbl", value_name = "PATH")]
    import_lbl: Option<String>,

    /// Export labels to the specified file (after analysis/import)
    #[arg(long = "export-lbl", alias = "export_lbl", value_name = "PATH")]
    export_lbl: Option<String>,

    /// Export assembly to the specified file (after analysis/import)
    #[arg(long = "export-asm", alias = "export_asm", value_name = "PATH")]
    export_asm: Option<String>,

    /// Export HTML to the specified file (after analysis/import)
    #[arg(long = "export-html", alias = "export_html", value_name = "PATH")]
    export_html: Option<String>,

    /// Override assembler format (64tass, acme, ca65, kick)
    #[arg(long, value_name = "NAME")]
    assembler: Option<String>,

    /// Run in headless mode (no TUI, only .regen2000proj files supported)
    #[arg(long)]
    headless: bool,

    /// Verify export roundtrip (export → assemble → diff). Implies --headless
    #[arg(long)]
    verify: bool,

    /// Run MCP server (HTTP, default port 3000)
    #[arg(long = "mcp-server")]
    mcp_server: bool,

    /// Port for the HTTP MCP server
    #[arg(long = "mcp-port", value_name = "PORT", default_value_t = events::DEFAULT_MCP_PORT)]
    mcp_port: u16,

    /// Run MCP server (stdio, headless)
    #[arg(long = "mcp-server-stdio", conflicts_with = "mcp_server")]
    mcp_server_stdio: bool,

    /// Auto-connect to VICE binary monitor at HOST:PORT (e.g. localhost:6502)
    #[arg(long, value_name = "HOST:PORT")]
    vice: Option<String>,

    /// Dump embedded system config files (system-*.toml) to the specified directory and exit
    #[arg(
        long = "dump-system-config-files",
        alias = "dump-platform-config-files",
        value_name = "PATH"
    )]
    dump_system_config_files: Option<String>,

    /// Dump built-in theme files (theme-*.toml) to the specified directory and exit
    #[arg(long = "dump-theme-files", value_name = "PATH")]
    dump_theme_files: Option<String>,

    /// Dump built-in enum files (enum-*.toml) to the specified directory and exit
    #[arg(long = "dump-enum-files", value_name = "PATH")]
    dump_enum_files: Option<String>,
}

// ---------------------------------------------------------------------------
// File type classification
// ---------------------------------------------------------------------------

/// Detected file type from its extension.
enum InputFileType {
    DiskImage,
    TapeImage,
    CartImage,
    Other,
}

/// Classify a file path by its extension into one of the supported image types.
fn classify_input_file(file_str: &str) -> InputFileType {
    let path = Path::new(file_str);
    match path.extension().and_then(|e| e.to_str()) {
        Some(ext)
            if ext.eq_ignore_ascii_case("d64")
                || ext.eq_ignore_ascii_case("d71")
                || ext.eq_ignore_ascii_case("d81") =>
        {
            InputFileType::DiskImage
        }
        Some(ext) if ext.eq_ignore_ascii_case("t64") => InputFileType::TapeImage,
        Some(ext) if ext.eq_ignore_ascii_case("crt") => InputFileType::CartImage,
        _ => InputFileType::Other,
    }
}

// ---------------------------------------------------------------------------
// Logging
// ---------------------------------------------------------------------------

/// Builds the global logger configuration, explicitly ignoring `mos6502`
/// per-instruction debug logging so 6502 emulation never performs disk I/O.
#[must_use]
fn build_logger_config() -> Config {
    ConfigBuilder::new()
        .add_filter_ignore_str("mos6502")
        .build()
}

/// Initializes the global logger on a best-effort basis, writing to [`assets::user_log_path`].
///
/// Uses [`LevelFilter::Info`] so third-party crates (in particular `mos6502::cpu`,
/// which emits a `log::debug!` on every executed 6502 instruction) short-circuit at
/// the inline `log::max_level()` check without formatting strings or locking the log file.
fn init_logging() {
    let log_path = assets::user_log_path();
    if let Some(parent) = log_path.parent()
        && !parent.as_os_str().is_empty()
        && fs::create_dir_all(parent).is_err()
    {
        return;
    }
    let Ok(log_file) = File::create(&log_path) else {
        return;
    };
    if WriteLogger::init(LevelFilter::Info, build_logger_config(), log_file).is_ok() {
        log::info!("Regenerator 2000 started");
    }
}

// ---------------------------------------------------------------------------
// CLI validation helpers
// ---------------------------------------------------------------------------

/// Returns `true` if `path` has the `.regen2000proj` extension required by headless mode.
#[must_use]
fn is_valid_headless_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("regen2000proj"))
}

/// Validates headless mode arguments: requires a `.regen2000proj` file unless running as an MCP
/// server, and rejects non-`.regen2000proj` paths whenever a file is provided.
fn validate_headless_invocation(
    headless: bool,
    mcp_server: bool,
    file_to_load: Option<&str>,
) -> std::result::Result<(), String> {
    if !headless {
        return Ok(());
    }
    match file_to_load {
        Some(file_str) if !is_valid_headless_path(Path::new(file_str)) => Err(format!(
            "Error: Headless mode only supports .regen2000proj files\n\
             File provided: {file_str}\n\
             Reason: Other formats require interactive UI for configuration\n\
             Solution: Load file in UI mode, configure, then save as .regen2000proj"
        )),
        None if !mcp_server => Err(
            "Error: Headless mode requires a .regen2000proj input file (unless using --mcp-server or --mcp-server-stdio)"
                .to_string(),
        ),
        _ => Ok(()),
    }
}

/// Validates that CLI batch label/export flags have an already-loaded document to operate on.
///
/// Container images (`.d64`/`.d71`/`.d81`, `.t64`, `.crt`) defer entry/bank selection to
/// interactive TUI dialogs, and invoking batch flags without any loaded file or recent project
/// would otherwise silently export an empty document.
fn validate_batch_operations_have_document(
    has_batch_ops: bool,
    loaded_ok: bool,
    file_to_load: Option<&str>,
) -> std::result::Result<(), String> {
    if !has_batch_ops || loaded_ok {
        return Ok(());
    }
    if let Some(file_str) = file_to_load
        && matches!(
            classify_input_file(file_str),
            InputFileType::DiskImage | InputFileType::TapeImage | InputFileType::CartImage
        )
    {
        return Err(format!(
            "Error: Batch label/export flags (--import-lbl, --export-lbl, --export-asm, --export-html) cannot run directly on container image '{file_str}'.\n\
             Reason: Disk (.d64/.d71/.d81), tape (.t64), and cartridge (.crt) images require interactive selection before a document is loaded.\n\
             Solution: Open the image in the TUI, select an entry or bank, save as .regen2000proj, and run the flags on that project file."
        ));
    }
    Err(
        "Error: Batch label/export flags (--import-lbl, --export-lbl, --export-asm, --export-html) require a loaded file or project."
            .to_string(),
    )
}

/// Parse an assembler name string into the corresponding `Assembler` enum variant.
fn parse_assembler_name(name: &str) -> Assembler {
    match name.to_ascii_lowercase().as_str() {
        "64tass" | "tass64" | "tass" => Assembler::Tass64,
        "acme" => Assembler::Acme,
        "ca65" | "cc65" => Assembler::Ca65,
        "kick" | "kickassembler" | "kickasm" => Assembler::Kick,
        _ => {
            eprintln!("Error: Unknown assembler '{name}'. Valid values: 64tass, acme, ca65, kick");
            process::exit(1);
        }
    }
}

// ---------------------------------------------------------------------------
// Image loading helpers
// ---------------------------------------------------------------------------

/// Parsed data from a disk image (D64/D71/D81).
struct DiskImageData {
    files: Vec<D64FileEntry>,
    data: Vec<u8>,
    path: PathBuf,
}

/// Parsed data from a tape image (T64).
struct TapeImageData {
    files: Vec<T64Entry>,
    data: Vec<u8>,
    path: PathBuf,
}

/// Parsed data from a cartridge image (CRT or magic-verified PRG-headed cartridge).
struct CartImageData {
    source: CartridgeLoadSource,
    path: PathBuf,
}

/// Load and parse a D64/D71/D81 disk image. Returns `None` on error (with
/// messages printed to stderr). In headless mode, errors cause `exit(1)`.
fn load_disk_image(file_str: &str, headless: bool) -> Option<DiskImageData> {
    let path = PathBuf::from(file_str);
    match fs::read(&path) {
        Ok(data) => match d64::parse_d64_directory(&data) {
            Ok(files) => Some(DiskImageData { files, data, path }),
            Err(e) => {
                eprintln!("Error parsing D64/D71/D81 file: {e}");
                if headless {
                    process::exit(1);
                }
                None
            }
        },
        Err(e) => {
            eprintln!("Error reading file: {e}");
            if headless {
                process::exit(1);
            }
            None
        }
    }
}

/// Load and parse a T64 tape image.
fn load_tape_image(file_str: &str, headless: bool) -> Option<TapeImageData> {
    let path = PathBuf::from(file_str);
    match fs::read(&path) {
        Ok(data) => match t64::parse_t64_directory(&data) {
            Ok(files) => Some(TapeImageData { files, data, path }),
            Err(e) => {
                eprintln!("Error parsing T64 file: {e}");
                if headless {
                    process::exit(1);
                }
                None
            }
        },
        Err(e) => {
            eprintln!("Error reading file: {e}");
            if headless {
                process::exit(1);
            }
            None
        }
    }
}

/// Load and parse a `.crt` container or magic-verified PRG-headed cartridge image.
fn load_cart_image(file_str: &str, headless: bool) -> Option<CartImageData> {
    let path = PathBuf::from(file_str);
    match fs::read(&path) {
        Ok(data) => match crt::parse_crt_or_prg_cartridge(&data) {
            Ok(source) => Some(CartImageData { source, path }),
            Err(e) => {
                eprintln!("Error parsing CRT file: {e}");
                if headless {
                    process::exit(1);
                }
                None
            }
        },
        Err(e) => {
            eprintln!("Error reading file: {e}");
            if headless {
                process::exit(1);
            }
            None
        }
    }
}

// ---------------------------------------------------------------------------
// CLI "batch" operations (import/export labels, export asm)
// ---------------------------------------------------------------------------

/// Import VICE labels from a file into `app_state`.
fn import_labels(app_state: &mut AppState, lbl_path: String, headless: bool, mcp_server: bool) {
    match app_state.import_vice_labels(PathBuf::from(lbl_path)) {
        Ok(msg) => {
            if headless && !mcp_server {
                println!("{msg}");
            }
        }
        Err(e) => {
            eprintln!("Error importing labels: {e}");
            if headless {
                process::exit(1);
            }
        }
    }
}

/// Export VICE labels from `app_state` to a file.
fn export_labels(app_state: &mut AppState, path_str: String, headless: bool, mcp_server: bool) {
    let path = PathBuf::from(path_str);
    match app_state.export_vice_labels(path) {
        Ok(msg) => {
            if headless && !mcp_server {
                println!("{msg}");
            }
        }
        Err(e) => {
            eprintln!("Error exporting labels: {e}");
            if headless {
                process::exit(1);
            }
        }
    }
}

/// Export assembly source from `app_state` to a file.
fn export_assembly(app_state: &AppState, path: &Path, headless: bool, mcp_server: bool) {
    match exporter::export_asm(app_state, path) {
        Ok(()) => {
            if headless && !mcp_server {
                println!("Assembly exported to {path:?}");
            }
        }
        Err(e) => {
            eprintln!("Error exporting assembly: {e}");
            if headless {
                process::exit(1);
            }
        }
    }
}

/// Export HTML from `app_state` to a file.
fn export_html(app_state: &AppState, path: &Path, headless: bool, mcp_server: bool) {
    match exporter::export_html(app_state, path) {
        Ok(()) => {
            if headless && !mcp_server {
                println!("HTML exported to {path:?}");
            }
        }
        Err(e) => {
            eprintln!("Error exporting HTML: {e}");
            if headless {
                process::exit(1);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Roundtrip verification
// ---------------------------------------------------------------------------

/// Run roundtrip verification (export → assemble → diff) and exit.
fn run_verify(app_state: &AppState) {
    println!("\nRoundtrip Export Verification");
    println!("=============================");
    let results = exporter::verify_all_assemblers(app_state);
    let mut all_passed = true;
    let mut any_ran = false;
    for r in &results {
        println!("{r}");
        if r.success {
            any_ran = true;
        } else if !r.message.contains("not found in PATH") {
            // "not found in PATH" means the assembler simply isn't installed — not a failure
            all_passed = false;
            any_ran = true;
        }
    }
    if !any_ran {
        eprintln!("\nNo assemblers found — install at least one to verify.");
        process::exit(1);
    }
    if all_passed {
        println!("\n✓ All roundtrip verifications passed.");
    } else {
        eprintln!("\n✗ Some roundtrip verifications failed.");
        process::exit(1);
    }
}

// ---------------------------------------------------------------------------
// Headless MCP server
// ---------------------------------------------------------------------------

/// Run the MCP server in headless mode (stdio or HTTP, no TUI).
fn run_headless_mcp(mut app_state: AppState, use_stdio: bool, mcp_port: u16) -> Result<()> {
    if use_stdio {
        let _theme = Theme::from_name(&app_state.system_config.theme);
        let view_state = CoreViewState::new();
        mcp::stdio::run_headless_stdio_loop(app_state, view_state);
    } else {
        let mut view_state = CoreViewState::new();
        let (mcp_req_tx, mut mcp_req_rx) = tokio::sync::mpsc::channel(100);

        let rt = Runtime::new()?;
        rt.block_on(async {
            tokio::spawn(async move {
                if let Err(e) = mcp::http::run_server(mcp_port, mcp_req_tx).await {
                    eprintln!("Failed to start MCP server: {e}");
                    process::exit(1);
                }
            });

            while let Some(req) = mcp_req_rx.recv().await {
                let response = mcp::handler::handle_request(&req, &mut app_state, &mut view_state);
                let _ = req.response_sender.send(response);
            }
        });
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Terminal setup / teardown
// ---------------------------------------------------------------------------

/// Convenience alias for the TUI terminal type.
type Term = Terminal<CrosstermBackend<io::Stdout>>;

/// Resources and capability probe results produced during interactive TUI startup.
struct TerminalSetup {
    /// Ratatui terminal backed by `stdout`.
    terminal: Term,
    /// Terminal graphics picker detected via stdio probing (or `Halfblocks` fallback).
    picker: Picker,
    /// Outcome of enabling Crossterm keyboard disambiguation flags (non-fatal if unsupported).
    keyboard_enhancement_result: Result<(), io::Error>,
}

/// Initializes TUI terminal mode and probes graphics capabilities.
///
/// Probes graphics capabilities **after** `EnterAlternateScreen` so cursor queries do not
/// pollute primary scrollback. Probes **before** `EnableMouseCapture`,
/// `PushKeyboardEnhancementFlags`, and `spawn_input_thread` so SGR mouse events or key
/// escapes cannot interrupt `cap_parser` mid-sequence.
///
/// # Errors
///
/// Returns an error if raw mode, alternate screen setup, mouse capture, or terminal
/// backend creation fails.
fn setup_terminal() -> Result<TerminalSetup> {
    enable_raw_mode()?;
    let mut stdout = io::stdout();

    // Critical: Set Panic Hook to restore terminal
    let default_hook = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        let _ = disable_raw_mode();
        let _ = execute!(io::stdout(), LeaveAlternateScreen, DisableMouseCapture);
        let _ = execute!(io::stdout(), PopKeyboardEnhancementFlags, SetTitle(""));

        // Log the panic
        log::error!("Panic: {info:?}");

        // Print to stderr
        eprintln!("Panic: {info:?}");

        default_hook(info);
    }));

    // Enter alternate screen before probing so cursor-position probes never
    // pollute the user's primary scrollback buffer.
    execute!(stdout, EnterAlternateScreen)?;

    // Probe graphics capabilities and cell pixel size before enabling mouse capture,
    // keyboard flags, or the input thread so unsolicited escapes cannot interrupt parsing.
    let picker = terminal_graphics::probe_terminal_picker();

    // Enable mouse capture after probing so SGR mouse motion cannot interrupt `cap_parser`.
    execute!(stdout, EnableMouseCapture)?;

    // Optional setup: Keyboard Enhancement (might fail on legacy Windows)
    let keyboard_enhancement_result = execute!(
        stdout,
        PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
    );

    let backend = CrosstermBackend::new(stdout);
    let terminal = Terminal::new(backend)?;

    Ok(TerminalSetup {
        terminal,
        picker,
        keyboard_enhancement_result,
    })
}

/// Restore the terminal to its original state after TUI mode.
fn restore_terminal(terminal: &mut Term) -> Result<()> {
    disable_raw_mode()?;
    execute!(
        terminal.backend_mut(),
        LeaveAlternateScreen,
        DisableMouseCapture,
    )?;

    // Try to pop enhancement flags and clear terminal title, ignore errors
    let _ = execute!(
        terminal.backend_mut(),
        PopKeyboardEnhancementFlags,
        SetTitle("")
    );

    terminal.show_cursor()?;
    Ok(())
}

// ---------------------------------------------------------------------------
// UI initialisation helpers
// ---------------------------------------------------------------------------

/// If image data was parsed (disk/tape/cart), open the appropriate picker
/// dialog in the UI state, or load single-view `.crt` images directly.
fn open_image_picker_dialog(
    ui_state: &mut UIState,
    core: &mut Core,
    disk_image_data: Option<DiskImageData>,
    tape_image_data: Option<TapeImageData>,
    cart_image_data: Option<CartImageData>,
) {
    if let Some(DiskImageData { files, data, path }) = disk_image_data {
        let dialog = ContainerPickerDialog::new_d64(files, data, path);
        ui_state.active_dialog = Some(Box::new(dialog));
    } else if let Some(TapeImageData { files, data, path }) = tape_image_data {
        let dialog = ContainerPickerDialog::new_t64(files, data, path);
        ui_state.active_dialog = Some(Box::new(dialog));
    } else if let Some(CartImageData { source, path }) = cart_image_data {
        let load_result = match source {
            CartridgeLoadSource::ViceCrt(crt_header) => {
                let views = crt::build_cartridge_views(&crt_header);
                // Multi-view cartridges open the bank picker; single-view cartridges load directly
                // so `restore_session` opens `ImportContextDialog` immediately.
                if views.len() > 1 {
                    let dialog = CrtBankPickerDialog::new(crt_header, views, path);
                    ui_state.active_dialog = Some(Box::new(dialog));
                    return;
                }
                let Some(boot_view) = crt::select_boot_view(&views) else {
                    ui_state.set_status_message("Error loading CRT: no loadable cartridge views");
                    return;
                };
                core.state.load_cartridge_view(boot_view, Some(path))
            }
            CartridgeLoadSource::PrgCartridge(view) => {
                core.state.load_cartridge_view(&view, Some(path))
            }
        };

        match load_result {
            Ok(loaded_data) => {
                ui_state.restore_session(&loaded_data, &core.state);
                // Sync the restored view state back to Core so it is not overwritten by run_app.
                core.view = ui_state.core.clone();
            }
            Err(e) => {
                ui_state.set_status_message(format!("Error loading CRT: {e}"));
            }
        }
    }
}

/// Apply the initial load result (from `resolve_initial_load`) to the UI state,
/// restoring the session or setting an error status message.
fn apply_initial_load_result(
    ui_state: &mut UIState,
    core: &mut Core,
    initial_load_result: Option<CoreResult<InitialLoad>>,
    file_was_specified: bool,
) {
    if let Some(result) = initial_load_result {
        match result {
            Ok(loaded) => {
                ui_state.restore_session(&loaded.data, &core.state);
                // Sync the restored view state back to Core so it's not overwritten by run_app
                core.view = ui_state.core.clone();
                if !file_was_specified && loaded.data.migrated_from_version.is_none() {
                    ui_state
                        .set_status_message(format!("Loaded recent project: {:?}", loaded.path));
                }
            }
            Err(e) => {
                if file_was_specified {
                    ui_state.set_status_message(format!("Error loading file: {e}"));
                } else {
                    ui_state.set_status_message(format!("Failed to load recent: {e}"));
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Background thread spawning
// ---------------------------------------------------------------------------

/// Spawn the TUI input reader thread.
fn spawn_input_thread(event_tx: &Sender<AppEvent>) {
    let tui_tx = event_tx.clone();
    thread::spawn(move || {
        while let Ok(event) = crossterm::event::read() {
            if tui_tx.send(AppEvent::Crossterm(event)).is_err() {
                break;
            }
        }
    });
}

/// Spawn the version-update check thread (async HTTP call).
fn spawn_update_check(event_tx: &Sender<AppEvent>) {
    let update_tx = event_tx.clone();
    thread::spawn(move || {
        let Ok(rt) = Runtime::new() else {
            return;
        };
        rt.block_on(async {
            if let Some(version) = check_for_new_version().await {
                let _ = update_tx.send(AppEvent::UpdateAvailable(version));
            }
        });
    });
}

/// Connects to the VICE Binary Monitor at `vice_addr`.
fn connect_vice(
    app_state: &mut AppState,
    ui_state: &mut UIState,
    vice_addr: &str,
    event_tx: &Sender<AppEvent>,
) {
    match events::connect_vice_client(app_state, vice_addr, event_tx) {
        Ok(()) => {
            ui_state.set_status_message(format!("Connecting to VICE at {vice_addr}..."));
        }
        Err(e) => {
            ui_state.set_status_message(e.to_string());
        }
    }
}

// ---------------------------------------------------------------------------
// Version check
// ---------------------------------------------------------------------------

async fn fetch_latest_tag() -> Result<String> {
    const API_URL: &str =
        "https://api.github.com/repos/ricardoquesada/regenerator2000/releases/latest";

    let client = Client::builder()
        .user_agent(concat!(
            env!("CARGO_PKG_NAME"),
            "/",
            env!("CARGO_PKG_VERSION")
        ))
        .timeout(Duration::from_secs(10))
        .build()
        .context("failed to build HTTP client")?;

    let json: Value = client
        .get(API_URL)
        .send()
        .await
        .context("request failed")?
        .error_for_status()
        .context("GitHub API returned error status")?
        .json()
        .await
        .context("failed to parse JSON response")?;

    let tag_name = json["tag_name"]
        .as_str()
        .context("missing 'tag_name' in GitHub API response")?;
    Ok(tag_name.to_string())
}

async fn check_for_new_version() -> Option<String> {
    const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

    let tag_name = match fetch_latest_tag().await {
        Ok(tag) => tag,
        Err(e) => {
            log::warn!("Update check failed: {e:#}");
            return None;
        }
    };
    let remote_version = tag_name.trim_start_matches(['v', 'V']);

    if is_newer_version(CURRENT_VERSION, remote_version) {
        Some(remote_version.to_string())
    } else {
        None
    }
}

/// Parsed semantic version with optional pre-release suffix.
#[derive(Debug, Clone, Copy)]
struct ParsedVersion<'version> {
    major: u32,
    minor: u32,
    patch: u32,
    pre_release: Option<&'version str>,
}

impl<'version> ParsedVersion<'version> {
    /// Parses a SemVer-style version string (with optional leading `v`/`V` and `+build`).
    #[must_use]
    fn parse(input: &'version str) -> Option<Self> {
        let trimmed = input.trim();
        let no_prefix = trimmed.strip_prefix(['v', 'V']).unwrap_or(trimmed);
        let without_build = no_prefix
            .split_once('+')
            .map_or(no_prefix, |(before, _)| before);

        let (core, pre_release) = match without_build.split_once('-') {
            Some((core, pre_release)) => {
                if pre_release.is_empty() || pre_release.split('.').any(str::is_empty) {
                    return None;
                }
                (core, Some(pre_release))
            }
            None => (without_build, None),
        };

        let mut core_parts = core.split('.');
        let major: u32 = core_parts.next().and_then(|part| part.parse().ok())?;
        let minor: u32 = match core_parts.next() {
            Some(part) => part.parse().ok()?,
            None => 0,
        };
        let patch: u32 = match core_parts.next() {
            Some(part) => part.parse().ok()?,
            None => 0,
        };
        if core_parts.next().is_some() {
            return None;
        }

        Some(Self {
            major,
            minor,
            patch,
            pre_release,
        })
    }

    #[must_use]
    fn is_newer_than(&self, other: &Self) -> bool {
        let core_ordering =
            (self.major, self.minor, self.patch).cmp(&(other.major, other.minor, other.patch));
        if core_ordering != Ordering::Equal {
            return core_ordering.is_gt();
        }

        match (self.pre_release, other.pre_release) {
            // Stable release outranks any pre-release of the same core version.
            (None, Some(_)) => true,
            (_, None) => false,
            (Some(self_pre), Some(other_pre)) => compare_pre_release(self_pre, other_pre).is_gt(),
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum PreReleaseChunk<'version> {
    Numeric(&'version str),
    Text(&'version str),
}

#[must_use]
fn next_pre_release_chunk(s: &str) -> Option<(PreReleaseChunk<'_>, &str)> {
    let first = s.as_bytes().first()?;
    let is_digit = first.is_ascii_digit();
    let split_index = s
        .as_bytes()
        .iter()
        .position(|b| b.is_ascii_digit() != is_digit)
        .unwrap_or(s.len());
    let (head, rest) = s.split_at(split_index);
    let chunk = if is_digit {
        PreReleaseChunk::Numeric(head)
    } else {
        PreReleaseChunk::Text(head)
    };
    Some((chunk, rest))
}

#[must_use]
fn compare_pre_release_identifier(mut a: &str, mut b: &str) -> Ordering {
    loop {
        match (next_pre_release_chunk(a), next_pre_release_chunk(b)) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some((chunk_a, rest_a)), Some((chunk_b, rest_b))) => {
                let ordering = match (chunk_a, chunk_b) {
                    // Compare decimal magnitudes without integer overflow.
                    (PreReleaseChunk::Numeric(digits_a), PreReleaseChunk::Numeric(digits_b)) => {
                        let trimmed_a = digits_a.trim_start_matches('0');
                        let trimmed_b = digits_b.trim_start_matches('0');
                        (trimmed_a.len(), trimmed_a).cmp(&(trimmed_b.len(), trimmed_b))
                    }
                    (PreReleaseChunk::Text(text_a), PreReleaseChunk::Text(text_b)) => {
                        text_a.cmp(text_b)
                    }
                    // Numeric identifiers always have lower precedence than non-numeric.
                    (PreReleaseChunk::Numeric(_), PreReleaseChunk::Text(_)) => Ordering::Less,
                    (PreReleaseChunk::Text(_), PreReleaseChunk::Numeric(_)) => Ordering::Greater,
                };
                if ordering != Ordering::Equal {
                    return ordering;
                }
                a = rest_a;
                b = rest_b;
            }
        }
    }
}

#[must_use]
fn compare_pre_release(a: &str, b: &str) -> Ordering {
    let mut a_parts = a.split('.');
    let mut b_parts = b.split('.');
    loop {
        match (a_parts.next(), b_parts.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(part_a), Some(part_b)) => {
                let ordering = compare_pre_release_identifier(part_a, part_b);
                if ordering != Ordering::Equal {
                    return ordering;
                }
            }
        }
    }
}

#[must_use]
fn is_newer_version(current: &str, remote: &str) -> bool {
    let (Some(current_version), Some(remote_version)) =
        (ParsedVersion::parse(current), ParsedVersion::parse(remote))
    else {
        return false;
    };
    remote_version.is_newer_than(&current_version)
}

// ===========================================================================
// main
// ===========================================================================

fn main() -> Result<()> {
    let config_dir_display = assets::user_config_systems_dir().map_or_else(
        || "(could not determine)".to_string(),
        |p| p.display().to_string(),
    );
    let log_file_display = assets::user_log_path().display().to_string();
    let after_help = format!(
        "Supported file types: .prg, .sid, .crt, .t64, .d64, .d71, .d81, .vsf, .dis65, .bin, .raw, .regen2000proj\n\nConfig directory: {config_dir_display}\nLog file: {log_file_display}"
    );

    let matches = <Cli as CommandFactory>::command()
        .after_help(after_help)
        .get_matches();
    let cli = match <Cli as FromArgMatches>::from_arg_matches(&matches) {
        Ok(cli) => cli,
        Err(e) => e.exit(),
    };

    let file_to_load = cli.file;
    let labels_to_import = cli.import_lbl;
    let export_lbl_path = cli.export_lbl;
    let export_asm_path = cli.export_asm;
    let export_html_path = cli.export_html;
    let assembler_override = cli.assembler;
    let verify = cli.verify;

    // Handle --dump-system-config-files early: write files and exit
    if let Some(dest) = cli.dump_system_config_files {
        let dest_path = PathBuf::from(&dest);
        if let Err(e) = assets::dump_system_config_files(&dest_path) {
            eprintln!("Error: {e}");
            process::exit(1);
        }
        return Ok(());
    }

    // Handle --dump-theme-files early: write files and exit
    if let Some(dest) = cli.dump_theme_files {
        let dest_path = PathBuf::from(&dest);
        if let Err(e) = theme_file::dump_theme_files(&dest_path) {
            eprintln!("Error: {e}");
            process::exit(1);
        }
        return Ok(());
    }

    // Handle --dump-enum-files early: write files and exit
    if let Some(dest) = cli.dump_enum_files {
        let dest_path = PathBuf::from(&dest);
        if let Err(e) = assets::dump_enum_files(&dest_path) {
            eprintln!("Error: {e}");
            process::exit(1);
        }
        return Ok(());
    }

    let mcp_server_stdio = cli.mcp_server_stdio;
    let mcp_port = cli.mcp_port;
    let headless = cli.headless || cli.verify || cli.mcp_server_stdio;
    let mcp_server = cli.mcp_server || cli.mcp_server_stdio;

    init_logging();

    // Validate headless mode restrictions
    if let Err(msg) = validate_headless_invocation(headless, mcp_server, file_to_load.as_deref()) {
        eprintln!("{msg}");
        process::exit(1);
    }

    // Create Core and load the real system config from disk
    let mut core = Core::new();
    core.state.system_config = SystemConfig::load();
    if headless {
        core.state.system_config.disable_persistence = true;
    }

    // Load built-in and global enums
    core.state.builtin_enums = assets::load_builtin_enums();
    if let Some(dir) = assets::user_config_enums_dir() {
        core.state.user_global_enums = assets::load_global_enums(&dir);
    }

    // 1. Load file / project based on detected file type
    let mut initial_load_result = None;
    let mut disk_image_data = None;
    let mut tape_image_data = None;
    let mut cart_image_data = None;

    if let Some(file_str) = &file_to_load {
        match classify_input_file(file_str) {
            InputFileType::DiskImage => {
                let Some(img) = load_disk_image(file_str, headless) else {
                    process::exit(1);
                };
                disk_image_data = Some(img);
            }
            InputFileType::TapeImage => {
                let Some(img) = load_tape_image(file_str, headless) else {
                    process::exit(1);
                };
                tape_image_data = Some(img);
            }
            InputFileType::CartImage => {
                let Some(img) = load_cart_image(file_str, headless) else {
                    process::exit(1);
                };
                cart_image_data = Some(img);
            }
            InputFileType::Other => {
                initial_load_result = core.state.resolve_initial_load(Some(file_str));
                if let Some(Ok(loaded)) = &initial_load_result
                    && headless
                    && !mcp_server
                {
                    println!("Loaded: {:?}", loaded.path);
                }
                if let Some(Err(e)) = &initial_load_result {
                    eprintln!("Error loading file: {e}");
                    if headless || file_to_load.is_some() {
                        process::exit(1);
                    }
                }
            }
        }
    } else if !headless {
        // No file specified in interactive TUI mode — try to load the most recent project
        initial_load_result = core.state.resolve_initial_load(None);
        if let Some(Err(e)) = &initial_load_result {
            eprintln!("Error loading file: {e}");
            // Don't exit — just proceed without a loaded file
        }
    }

    let has_batch_ops = labels_to_import.is_some()
        || export_lbl_path.is_some()
        || export_asm_path.is_some()
        || export_html_path.is_some();
    let loaded_ok = matches!(initial_load_result, Some(Ok(_)));
    if let Err(msg) =
        validate_batch_operations_have_document(has_batch_ops, loaded_ok, file_to_load.as_deref())
    {
        eprintln!("{msg}");
        process::exit(1);
    }

    // 2. Import labels
    if let Some(lbl_path) = labels_to_import {
        import_labels(&mut core.state, lbl_path, headless, mcp_server);
    }

    // 3. Export labels
    if let Some(path_str) = export_lbl_path {
        export_labels(&mut core.state, path_str, headless, mcp_server);
    }

    // 4. Apply assembler override (before export or verify)
    if let Some(ref name) = assembler_override {
        let assembler = parse_assembler_name(name);
        core.state.settings.assembler = assembler;
        if headless && !mcp_server {
            println!("Assembler overridden to: {assembler}");
        }
    }

    // 5. Export assembly
    if let Some(path_str) = export_asm_path {
        export_assembly(&core.state, Path::new(&path_str), headless, mcp_server);
    }

    // 6. Export HTML
    if let Some(path_str) = export_html_path {
        export_html(&core.state, Path::new(&path_str), headless, mcp_server);
    }

    // 7. Verify roundtrip (export → assemble → diff)
    if verify {
        run_verify(&core.state);
        return Ok(());
    }

    // Headless without MCP — nothing more to do
    if headless && !mcp_server {
        return Ok(());
    }

    // Headless MCP server (stdio or HTTP, no TUI)
    if headless && mcp_server {
        return run_headless_mcp(core.state, mcp_server_stdio, mcp_port);
    }

    // --- TUI mode ---

    // Probe terminal graphics only in interactive TUI mode after headless/MCP exits.
    let TerminalSetup {
        mut terminal,
        picker,
        keyboard_enhancement_result,
    } = setup_terminal()?;

    let theme = Theme::from_name(&core.state.system_config.theme);
    let mut ui_state = UIState::new(theme);
    ui_state.build_info = BuildInfo {
        git_sha: clean_vergen_env(option_env!("VERGEN_GIT_SHA")),
        git_commit_date: clean_vergen_env(option_env!("VERGEN_GIT_COMMIT_DATE")),
    };
    ui_state.mcp_port = mcp_port;
    // Replace the headless Halfblocks picker with the probed interactive terminal picker
    // and detect whether the terminal natively renders Unicode 13.0 Legacy Computing glyphs.
    ui_state.detected_petscii_glyph_set =
        terminal_graphics::detect_petscii_glyph_set(picker.protocol_type());
    ui_state.picker = Some(picker);

    // Open an image picker dialog if we loaded a container image
    open_image_picker_dialog(
        &mut ui_state,
        &mut core,
        disk_image_data,
        tape_image_data,
        cart_image_data,
    );

    // Report keyboard enhancement error if any
    if let Err(ref e) = keyboard_enhancement_result {
        ui_state.set_status_message(format!("Warning: Keyboard enhancement failed: {e}"));
    }

    // Apply the initial load result to the UI state
    apply_initial_load_result(
        &mut ui_state,
        &mut core,
        initial_load_result,
        file_to_load.is_some(),
    );

    // Unified Event Channel
    let (event_tx, event_rx) = mpsc::channel::<AppEvent>();

    // Spawn background threads
    spawn_input_thread(&event_tx);

    if core.state.system_config.check_for_updates {
        spawn_update_check(&event_tx);
    }

    if mcp_server {
        let _ = event_tx.send(AppEvent::McpStartRequested);
    }

    // Auto-connect to VICE if --vice flag provided
    if let Some(ref vice_addr) = cli.vice {
        connect_vice(&mut core.state, &mut ui_state, vice_addr, &event_tx);
    }

    // Run the main event loop
    let res = events::run_app(&mut terminal, core, ui_state, &event_tx, &event_rx);

    // Restore terminal
    restore_terminal(&mut terminal)?;

    res?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::error::ErrorKind;
    use log::{Level, Log, Metadata, Record};
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Cell;
    use regenerator2000_core::parser::cartridge::ImportProfile;
    use regenerator2000_core::parser::crt::{CrtChip, CrtHeader, CrtMachine};
    use regenerator2000_core::state::{Addr, System};
    use std::env;
    use std::sync::{Arc, Mutex};

    struct SharedBuf(Arc<Mutex<Vec<u8>>>);

    impl io::Write for SharedBuf {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0
                .lock()
                .expect("lock log buffer")
                .extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn logger_config_blocks_mos6502_and_caps_static_max_level_at_info() {
        assert_eq!(log::STATIC_MAX_LEVEL, LevelFilter::Info);

        let sink = Arc::new(Mutex::new(Vec::new()));
        let logger = WriteLogger::new(
            LevelFilter::Info,
            build_logger_config(),
            SharedBuf(Arc::clone(&sink)),
        );

        let mos_debug = Metadata::builder()
            .level(Level::Debug)
            .target("mos6502::cpu")
            .build();
        assert!(!logger.enabled(&mos_debug));

        // Even at Info level, records from `mos6502::*` are filtered out by `build_logger_config()`.
        logger.log(
            &Record::builder()
                .metadata(
                    Metadata::builder()
                        .level(Level::Info)
                        .target("mos6502::cpu")
                        .build(),
                )
                .args(format_args!("load A immediate: 32"))
                .build(),
        );
        assert!(sink.lock().expect("lock log buffer").is_empty());

        // Application Info records are written as expected.
        logger.log(
            &Record::builder()
                .metadata(
                    Metadata::builder()
                        .level(Level::Info)
                        .target("regenerator2000")
                        .build(),
                )
                .args(format_args!("Regenerator 2000 started"))
                .build(),
        );
        assert!(!sink.lock().expect("lock log buffer").is_empty());
    }

    #[test]
    fn main_open_image_picker_single_view_crt_syncs_core_view() {
        let frogger_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/6502/c64_frogger.crt");
        let frogger_bytes = fs::read(&frogger_path).expect("read c64_frogger.crt");
        let frogger_source =
            crt::parse_crt_or_prg_cartridge(&frogger_bytes).expect("parse c64_frogger.crt");

        let mut core = Core::new();
        core.state.system_config.config_path_override =
            Some(env::temp_dir().join("r2000_main_single_crt_cfg.toml"));
        let mut ui_state = UIState::new(Theme::default());

        open_image_picker_dialog(
            &mut ui_state,
            &mut core,
            None,
            None,
            Some(CartImageData {
                source: frogger_source,
                path: frogger_path,
            }),
        );

        assert_eq!(core.state.origin(), Addr(0x8000));
        assert_eq!(core.state.import_profile, ImportProfile::C64GenericCbm80);
        assert_eq!(core.state.entry_point, Some(Addr(0x8906)));
        assert_eq!(
            core.view, ui_state.core,
            "core.view must be synced with ui_state.core after single-view CRT load"
        );

        let dialog = ui_state
            .active_dialog
            .take()
            .expect("ImportContextDialog must be active after single-view CRT load");
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).expect("create test terminal");
        terminal
            .draw(|f| dialog.render(f, f.area(), &core.state, &mut ui_state))
            .expect("render ImportContextDialog");
        let rendered: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(Cell::symbol)
            .collect();
        assert!(rendered.contains("Import Context Setup"));
        assert!(rendered.contains("Entry Point Address: $8906"));
    }

    #[test]
    fn main_open_image_picker_multi_view_crt_pushes_picker() {
        let mut romh = vec![0x00; 0x2000];
        romh[0x0100] = 0x78;
        romh[0x0101] = 0x60;
        romh[0x1FFA..0x1FFC].copy_from_slice(&0xE200_u16.to_le_bytes());
        romh[0x1FFC..0x1FFE].copy_from_slice(&0xE100_u16.to_le_bytes());
        romh[0x1FFE..0x2000].copy_from_slice(&0xE300_u16.to_le_bytes());

        let easyflash_header = CrtHeader {
            machine: CrtMachine::C64,
            version: 0x0100,
            hardware_type: 32,
            exrom: 1,
            game: 0,
            subtype: 0,
            name: "EASYFLASH".to_string(),
            chips: vec![
                CrtChip {
                    chip_type: 2,
                    bank: 0,
                    load_address: 0x8000,
                    data: vec![0xEA; 0x2000],
                },
                CrtChip {
                    chip_type: 2,
                    bank: 0,
                    load_address: 0xA000,
                    data: romh,
                },
                CrtChip {
                    chip_type: 2,
                    bank: 1,
                    load_address: 0x8000,
                    data: vec![0xAA; 0x2000],
                },
                CrtChip {
                    chip_type: 2,
                    bank: 1,
                    load_address: 0xA000,
                    data: vec![0x55; 0x2000],
                },
            ],
        };

        let mut core = Core::new();
        core.state.system_config.config_path_override =
            Some(env::temp_dir().join("r2000_main_multi_crt_cfg.toml"));
        let mut ui_state = UIState::new(Theme::default());

        open_image_picker_dialog(
            &mut ui_state,
            &mut core,
            None,
            None,
            Some(CartImageData {
                source: CartridgeLoadSource::ViceCrt(easyflash_header),
                path: PathBuf::from("easyflash.crt"),
            }),
        );

        let dialog = ui_state
            .active_dialog
            .take()
            .expect("CrtBankPickerDialog must be active for multi-view CRT");
        let mut terminal = Terminal::new(TestBackend::new(100, 20)).expect("create test terminal");
        terminal
            .draw(|f| dialog.render(f, f.area(), &core.state, &mut ui_state))
            .expect("render CrtBankPickerDialog");
        let rendered: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(Cell::symbol)
            .collect();
        assert!(rendered.contains("Select Bank from easyflash.crt [EasyFlash]"));
        assert!(rendered.contains("ROMH (Ultimax Boot)"));
        assert!(rendered.contains("[Boot]"));
    }

    #[test]
    fn main_open_image_picker_prg_headed_vic20_crt_syncs_core_view_and_rejects_corrupt() {
        let omega_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/6502/vic20_omega_race_cart_generic_a000.crt");
        let omega_str = omega_path.to_str().expect("UTF-8 fixture path");
        let cart_data = load_cart_image(omega_str, false)
            .expect("PRG-headed VIC-20 CRT must load via load_cart_image");
        assert!(matches!(
            cart_data.source,
            CartridgeLoadSource::PrgCartridge(_)
        ));

        let mut core = Core::new();
        core.state.system_config.config_path_override =
            Some(env::temp_dir().join("r2000_main_vic20_prg_crt_cfg.toml"));
        let mut ui_state = UIState::new(Theme::default());

        open_image_picker_dialog(&mut ui_state, &mut core, None, None, Some(cart_data));

        assert_eq!(core.state.origin(), Addr(0xA000));
        assert_eq!(core.state.settings.system, System::Vic20);
        assert_eq!(core.state.import_profile, ImportProfile::Vic20A0Cbm);
        assert_eq!(core.state.entry_point, Some(Addr(0xA009)));
        assert_eq!(
            core.view, ui_state.core,
            "core.view must be synced with ui_state.core after PRG-headed CRT load"
        );

        let dialog = ui_state
            .active_dialog
            .take()
            .expect("ImportContextDialog must be active after PRG-headed CRT load");
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).expect("create test terminal");
        terminal
            .draw(|f| dialog.render(f, f.area(), &core.state, &mut ui_state))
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

        // Corrupt magicless .crt must return None from load_cart_image(path, false).
        let bad_path =
            env::temp_dir().join(format!("r2000_main_corrupt_crt_{}.crt", process::id()));
        fs::write(
            &bad_path,
            [
                0x00, 0xA0, 0xEA, 0xEA, 0xEA, 0xEA, 0xEA, 0xEA, 0xEA, 0xEA, 0xEA,
            ],
        )
        .expect("write corrupt test CRT");
        let bad_result = load_cart_image(bad_path.to_str().expect("UTF-8 temp path"), false);
        let _ = fs::remove_file(&bad_path);
        assert!(
            bad_result.is_none(),
            "corrupt magicless .crt must return None from load_cart_image"
        );
    }

    #[test]
    fn is_newer_version_handles_prereleases_and_natural_numbers() {
        // Beta-to-beta progression
        assert!(is_newer_version("1.0.0-beta0", "1.0.0-beta1"));
        assert!(!is_newer_version("1.0.0-beta1", "1.0.0-beta0"));
        assert!(!is_newer_version("1.0.0-beta1", "1.0.0-beta1"));

        // Natural multi-digit pre-release numbering (both concatenated and dot-separated)
        assert!(is_newer_version("1.0.0-beta2", "1.0.0-beta10"));
        assert!(!is_newer_version("1.0.0-beta10", "1.0.0-beta2"));
        assert!(is_newer_version("1.0.0-beta.2", "1.0.0-beta.10"));
        assert!(!is_newer_version("1.0.0-beta.10", "1.0.0-beta.2"));

        // Pre-release label ordering and stable graduation
        assert!(is_newer_version("1.0.0-alpha1", "1.0.0-beta0"));
        assert!(is_newer_version("1.0.0-beta0", "1.0.0-rc1"));
        assert!(is_newer_version("1.0.0-beta1", "1.0.0"));
        assert!(!is_newer_version("1.0.0", "1.0.0-beta1"));

        // Dot-separated length precedence and numeric < non-numeric
        assert!(is_newer_version("1.0.0-alpha", "1.0.0-alpha.1"));
        assert!(is_newer_version("1.0.0-alpha.1", "1.0.0-alpha.beta"));
        assert!(is_newer_version("1.0.0-1", "1.0.0-alpha"));
        assert!(!is_newer_version("1.0.0-alpha", "1.0.0-1"));

        // Core version precedence across pre-releases
        assert!(is_newer_version("0.9.27", "1.0.0-beta0"));
        assert!(is_newer_version("1.0.0", "1.0.1-beta0"));
        assert!(is_newer_version("1.0.1-beta0", "1.0.1"));
        assert!(is_newer_version("1.0.1", "1.1.0-beta0"));
        assert!(is_newer_version("1.1.0-beta0", "2.0.0"));

        // Leading v/V prefix and ignored +build metadata
        assert!(is_newer_version("v1.0.0-beta0", "v1.0.0-beta1"));
        assert!(is_newer_version("V1.0.0-beta0", "1.0.0-beta1"));
        assert!(!is_newer_version("1.0.0-beta1", "1.0.0-beta1+abc123"));
        assert!(!is_newer_version("1.0.0", "1.0.0+20261130"));

        // Very large numeric pre-release suffix must not overflow
        assert!(is_newer_version(
            "1.0.0-beta2",
            "1.0.0-beta99999999999999999999999999"
        ));
    }

    #[test]
    fn is_newer_version_rejects_malformed_inputs() {
        for bad in ["", "not-a-version", "1.0.0-", "1.0.0-beta..1", "1.2.3.4"] {
            assert!(
                ParsedVersion::parse(bad).is_none(),
                "expected parse failure for '{bad}'"
            );
            assert!(
                !is_newer_version("1.0.0-beta0", bad),
                "malformed remote '{bad}' must not report newer"
            );
            assert!(
                !is_newer_version(bad, "1.0.0"),
                "malformed current '{bad}' must not report newer"
            );
        }
    }

    #[test]
    fn cli_accepts_kebab_case_and_legacy_underscore_flags() {
        let kebab = Cli::try_parse_from([
            "regenerator2000",
            "--import-lbl",
            "in.lbl",
            "--export-lbl",
            "out.lbl",
            "--export-asm",
            "out.asm",
            "--export-html",
            "out.html",
            "game.regen2000proj",
        ])
        .expect("kebab-case CLI flags should parse");

        assert_eq!(kebab.import_lbl.as_deref(), Some("in.lbl"));
        assert_eq!(kebab.export_lbl.as_deref(), Some("out.lbl"));
        assert_eq!(kebab.export_asm.as_deref(), Some("out.asm"));
        assert_eq!(kebab.export_html.as_deref(), Some("out.html"));
        assert_eq!(kebab.file.as_deref(), Some("game.regen2000proj"));

        let legacy = Cli::try_parse_from([
            "regenerator2000",
            "--import_lbl",
            "in.lbl",
            "--export_lbl",
            "out.lbl",
            "--export_asm",
            "out.asm",
            "--export_html",
            "out.html",
            "game.regen2000proj",
        ])
        .expect("legacy underscore CLI flag aliases should still parse");

        assert_eq!(legacy.import_lbl.as_deref(), Some("in.lbl"));
        assert_eq!(legacy.export_lbl.as_deref(), Some("out.lbl"));
        assert_eq!(legacy.export_asm.as_deref(), Some("out.asm"));
        assert_eq!(legacy.export_html.as_deref(), Some("out.html"));
        assert_eq!(legacy.file.as_deref(), Some("game.regen2000proj"));
        assert_eq!(legacy.mcp_port, events::DEFAULT_MCP_PORT);

        let custom_port =
            Cli::try_parse_from(["regenerator2000", "--mcp-server", "--mcp-port", "4567"])
                .expect("--mcp-port should parse custom port");
        assert!(custom_port.mcp_server);
        assert_eq!(custom_port.mcp_port, 4567);
    }

    #[test]
    fn is_valid_headless_path_requires_regen2000proj_extension() {
        assert!(is_valid_headless_path(Path::new("demo.regen2000proj")));
        assert!(is_valid_headless_path(Path::new("/tmp/GAME.REGEN2000PROJ")));
        assert!(!is_valid_headless_path(Path::new("foo")));
        assert!(!is_valid_headless_path(Path::new("/tmp/demo")));
        assert!(!is_valid_headless_path(Path::new("demo.prg")));
        assert!(!is_valid_headless_path(Path::new("archive.tar.gz")));
    }

    #[test]
    fn validate_headless_invocation_requires_project_file_unless_mcp() {
        assert!(validate_headless_invocation(false, false, None).is_ok());
        assert!(validate_headless_invocation(true, true, None).is_ok());
        assert!(validate_headless_invocation(true, false, Some("demo.regen2000proj")).is_ok());
        assert!(validate_headless_invocation(true, false, None).is_err());
        assert!(validate_headless_invocation(true, false, Some("demo.prg")).is_err());
        assert!(validate_headless_invocation(true, true, Some("demo.prg")).is_err());
    }

    #[test]
    fn cli_debug_assert_and_mcp_transport_conflict() {
        <Cli as CommandFactory>::command().debug_assert();

        let err = Cli::try_parse_from(["regenerator2000", "--mcp-server", "--mcp-server-stdio"])
            .err()
            .expect("--mcp-server and --mcp-server-stdio must conflict");
        assert_eq!(err.kind(), ErrorKind::ArgumentConflict);

        let headless_http = Cli::try_parse_from(["regenerator2000", "--headless", "--mcp-server"])
            .expect("--headless --mcp-server should parse");
        assert!(headless_http.headless);
        assert!(headless_http.mcp_server);
        assert!(!headless_http.mcp_server_stdio);
    }

    #[test]
    fn validate_batch_operations_rejects_containers_and_missing_document() {
        // Without batch ops, any load state is permitted (TUI picker or empty workspace).
        assert!(validate_batch_operations_have_document(false, false, None).is_ok());
        assert!(validate_batch_operations_have_document(false, false, Some("disk.d64")).is_ok());

        // With a loaded document, batch ops are permitted.
        assert!(validate_batch_operations_have_document(true, true, Some("demo.prg")).is_ok());
        assert!(validate_batch_operations_have_document(true, true, None).is_ok());

        // With batch ops and no loaded document, containers get a tailored message.
        for container in ["disk.d64", "disk.D71", "disk.d81", "tape.t64", "cart.crt"] {
            let err = validate_batch_operations_have_document(true, false, Some(container))
                .expect_err("container image with batch ops must be rejected");
            assert!(
                err.contains("container image") && err.contains(container),
                "unexpected error for {container}: {err}"
            );
        }

        // With batch ops and no file / failed recent load, emit a generic document-required error.
        let err = validate_batch_operations_have_document(true, false, None)
            .expect_err("missing document with batch ops must be rejected");
        assert!(
            err.contains("require a loaded file or project"),
            "unexpected error for missing doc: {err}"
        );
    }

    #[test]
    fn clean_vergen_env_falls_back_to_build_info_unknown() {
        assert_eq!(clean_vergen_env(None), BuildInfo::UNKNOWN);
        assert_eq!(clean_vergen_env(Some("")), BuildInfo::UNKNOWN);
        assert_eq!(
            clean_vergen_env(Some("VERGEN_IDEMPOTENT_OUTPUT")),
            BuildInfo::UNKNOWN
        );
        assert_eq!(clean_vergen_env(Some("abc1234")), "abc1234");
    }
}
