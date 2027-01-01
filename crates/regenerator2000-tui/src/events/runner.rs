//! Main TUI event loop, keyboard/mouse routing, and pre-render pane synchronization.

use super::app_event::AppEvent;
use super::input::handle_global_input;
use super::mcp::spawn_mcp_server_thread_on_port;
use super::vice::{connect_vice_client, handle_vice_event};
use crate::state::actions::AppAction;
use crate::ui::dialog_import_context::{ImportContextDialog, ImportContextDialogParams};
use crate::ui::menu::{Menu, SearchHistory, handle_menu_action};
use crate::ui::minimap_bar::MinimapBar;
use crate::ui::ui;
use crate::ui::view_bitmap::BitmapView;
use crate::ui::view_blocks::BlocksView;
use crate::ui::view_charset::CharsetView;
use crate::ui::view_debugger::DebuggerView;
use crate::ui::view_disassembly::DisassemblyView;
use crate::ui::view_hexdump::{HexDumpView, disassembly_line_sync_addr};
use crate::ui::view_sprites::SpritesView;
use crate::ui::widget::{self, Widget, WidgetResult};
use crate::ui_state::{ActivePane, RightPane, UIState};
use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use crossterm::execute;
use crossterm::terminal::SetTitle;
use ratatui::Terminal;
use ratatui::backend::Backend;
use ratatui::layout::Rect;
use regenerator2000_core::Core;
use regenerator2000_core::mcp::handler;
use regenerator2000_core::navigation::{
    self, AlignedGridRange, sync_grid_pane_from_disassembly, sync_hex_pane_from_disassembly,
};
use regenerator2000_core::state::{AppState, EntryAnalysisMode};
use regenerator2000_unpacker::{UnpackError, UnpackResult};
use std::io;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Duration;
use tokio::sync::oneshot;

/// Spawns a short-lived timer thread driving the ~1s debugger stop-flash countdown.
fn spawn_flash_tick_timer(tx: Sender<AppEvent>) {
    thread::spawn(move || {
        for _ in 0..8 {
            thread::sleep(Duration::from_millis(125));
            if tx.send(AppEvent::Tick).is_err() {
                break;
            }
        }
    });
}

/// Tells the main loop how to proceed after an event handler runs.
enum EventOutcome {
    /// Continue the loop and render when `should_render` is true.
    Continue,
    /// Skip non-press key repeat or release events.
    Skip,
    /// Quit the application.
    Quit,
}

/// Formats the terminal window title from the loaded project/binary filename and dirty flag.
#[must_use]
pub fn format_window_title(app_state: &AppState) -> String {
    let active_path = app_state
        .project_path
        .as_ref()
        .or(app_state.file_path.as_ref());
    let Some(raw_name) = active_path
        .and_then(|p| p.file_name())
        .map(|s| s.to_string_lossy())
        .filter(|s| !s.is_empty())
    else {
        return "Regenerator 2000".to_string();
    };
    let safe_name: String = raw_name.chars().filter(|c| !c.is_control()).collect();
    if safe_name.is_empty() {
        return "Regenerator 2000".to_string();
    }
    let dirty = if app_state.is_dirty() { "*" } else { "" };
    format!("Regenerator 2000 — {safe_name}{dirty}")
}

/// Emits a terminal `SetTitle` escape sequence only when the computed window title changed.
fn sync_window_title(app_state: &AppState, ui_state: &mut UIState) {
    let title = format_window_title(app_state);
    if ui_state.last_window_title.as_deref() != Some(title.as_str()) {
        let _ = execute!(io::stdout(), SetTitle(&title));
        ui_state.last_window_title = Some(title);
    }
}

/// Runs the main application event loop.
///
/// # Errors
/// Returns an error if terminal rendering or resizing operations fail.
pub fn run_app<B: Backend>(
    terminal: &mut Terminal<B>,
    mut core: Core,
    mut ui_state: UIState,
    event_tx: &Sender<AppEvent>,
    event_rx: &Receiver<AppEvent>,
) -> io::Result<()> {
    // Sync Core's initial view state into TUI's UIState
    ui_state.core = core.view.clone();

    // Initial render before event loop
    sync_window_title(&core.state, &mut ui_state);
    terminal
        .draw(|f| ui(f, &core.state, &mut ui_state))
        .map_err(|e| io::Error::other(e.to_string()))?;

    let mut should_render = false;
    let mut mcp_shutdown_tx: Option<oneshot::Sender<()>> = None;

    loop {
        // Wait for event (blocking)
        let Ok(event) = event_rx.recv() else { break };

        match event {
            AppEvent::Mcp(req) => {
                let prev_origin = core.state.origin();
                let prev_len = core.state.raw_data.len();
                let prev_undo = core.state.undo_stack.pointer();
                let is_tool_call = req.method == "tools/call";
                let tool_name = req
                    .params
                    .get("name")
                    .and_then(|v| v.as_str())
                    .map(str::to_string);

                let response = handler::handle_request(&req, &mut core.state, &mut ui_state);
                let _ = req.response_sender.send(response);

                if is_tool_call {
                    ui_state.invalidate_bitmap_cache();
                    let raw_data_changed = core.state.origin() != prev_origin
                        || core.state.raw_data.len() != prev_len
                        || matches!(
                            tool_name.as_deref(),
                            Some("r2000_unpack_binary" | "r2000_batch_execute")
                        );
                    if raw_data_changed {
                        ui_state.bump_unpack_generation();
                    }
                    if raw_data_changed || core.state.undo_stack.pointer() != prev_undo {
                        ui_state.bump_verify_generation();
                    }
                    ui_state.sync_core_to_tui();
                    ui_state.sync_status_message();
                    if let Some(dialog) = ui_state.active_dialog.as_mut() {
                        dialog.refresh(&core.state);
                    }
                }
                should_render = true;
            }
            AppEvent::McpStartRequested => {
                if mcp_shutdown_tx.is_some() || core.state.mcp_server_running {
                    ui_state.set_status_message("MCP Server is already running.".to_string());
                } else {
                    ui_state.set_status_message("Starting MCP Server...".to_string());
                    mcp_shutdown_tx = spawn_mcp_server_thread_on_port(event_tx, ui_state.mcp_port);
                }
                should_render = true;
            }
            AppEvent::McpStopRequested => {
                core.state.mcp_server_running = false;
                if let Some(tx) = mcp_shutdown_tx.take() {
                    let _ = tx.send(());
                    ui_state.set_status_message("Stopping MCP Server...".to_string());
                } else {
                    ui_state.set_status_message("MCP Server is not running.".to_string());
                }
                should_render = true;
            }
            AppEvent::McpServerStarted { port } => {
                core.state.mcp_server_running = true;
                ui_state.set_status_message(format!(
                    "MCP Server active on http://127.0.0.1:{port}/mcp"
                ));
                should_render = true;
            }
            AppEvent::McpServerStopped => {
                mcp_shutdown_tx = None;
                core.state.mcp_server_running = false;
                ui_state.set_status_message("MCP Server stopped.".to_string());
                should_render = true;
            }
            AppEvent::McpError(err_msg) => {
                mcp_shutdown_tx = None;
                core.state.mcp_server_running = false;
                ui_state.set_status_message(format!("MCP Error: {err_msg}"));
                should_render = true;
            }
            AppEvent::Vice {
                connection_id,
                event,
            } => {
                let prev_flash = ui_state.debugger_flash_remaining;
                handle_vice_event(connection_id, event, &mut core.state, &mut ui_state);
                if prev_flash == 0 && ui_state.debugger_flash_remaining > 0 {
                    spawn_flash_tick_timer(event_tx.clone());
                }
                should_render = true;
            }
            AppEvent::Tick => {
                // Drive time-based animations (e.g. easter egg typing effect and debugger stop flash).
                if ui_state.debugger_flash_remaining > 0 {
                    ui_state.debugger_flash_remaining -= 1;
                    should_render = true;
                }
                // Give the active dialog a chance to auto-close on a timer.
                if let Some(mut dialog) = ui_state.active_dialog.take() {
                    should_render = true;
                    let result = dialog.handle_tick(&mut core.state, &mut ui_state);
                    if matches!(result, WidgetResult::Close) {
                        // Dialog requested close — leave active_dialog as None and promote next queued dialog.
                        ui_state.promote_next_dialog();
                    } else {
                        ui_state.active_dialog = Some(dialog);
                    }
                }
            }
            AppEvent::UpdateAvailable(version) => {
                ui_state.new_version_available = Some(version);
                should_render = true;
            }
            AppEvent::UnpackProgress { generation, count } => {
                if generation == ui_state.unpack_generation {
                    ui_state.set_status_message(format!("Unpacking... ${count:08X}"));
                    should_render = true;
                }
            }
            AppEvent::UnpackComplete { generation, result } => {
                handle_unpack_complete(generation, result, &mut core, &mut ui_state);
                should_render = true;
            }
            AppEvent::VerifyComplete {
                generation,
                results,
            } => {
                if generation == ui_state.verify_generation {
                    let passed = results.iter().filter(|r| r.success).count();
                    let skipped = results.iter().filter(|r| r.is_skipped()).count();
                    let failed = results.len().saturating_sub(passed + skipped);
                    let summary = if failed == 0 && skipped == 0 {
                        format!("Verify Export: {passed}/{} passed", results.len())
                    } else if failed == 0 {
                        format!("Verify Export: {passed} passed, {skipped} skipped")
                    } else {
                        format!(
                            "Verify Export: {passed} passed, {failed} failed, {skipped} skipped"
                        )
                    };
                    ui_state.verify_results = Some(results);
                    ui_state.set_status_message(summary);
                    should_render = true;
                }
            }
            AppEvent::Crossterm(crossterm_event) => match crossterm_event {
                Event::Key(key) => {
                    match handle_key_event(
                        key,
                        &mut core,
                        &mut ui_state,
                        event_tx,
                        &mut should_render,
                    ) {
                        EventOutcome::Quit => break,
                        EventOutcome::Skip => continue,
                        EventOutcome::Continue => {}
                    }
                }
                Event::Mouse(mouse) => {
                    match handle_mouse_event(
                        mouse,
                        &mut core,
                        &mut ui_state,
                        event_tx,
                        &mut should_render,
                    ) {
                        EventOutcome::Quit => break,
                        EventOutcome::Continue | EventOutcome::Skip => {}
                    }
                }
                Event::Resize(width, height) => {
                    terminal
                        .resize(Rect::new(0, 0, width, height))
                        .map_err(|e| io::Error::other(e.to_string()))?;
                    should_render = true;
                }
                _ => {}
            },
        }

        // Render AFTER event processing (only when something changed)
        if should_render {
            sync_views_before_render(&core.state, &mut ui_state);
            sync_window_title(&core.state, &mut ui_state);

            terminal
                .draw(|f| ui(f, &core.state, &mut ui_state))
                .map_err(|e| io::Error::other(e.to_string()))?;

            // After render, sync BACK any TUI-driven view changes to Core
            ui_state.sync_tui_to_core();
            core.view = ui_state.core.clone();

            should_render = false;
        }
    }

    ui_state.bump_verify_generation();
    if let Some(tx) = mcp_shutdown_tx.take() {
        let _ = tx.send(());
    }

    Ok(())
}

/// Processes the result of a background unpack operation.
///
/// On success, loads the unpacked binary into the application state without running
/// entry-point flow analysis yet ([`EntryAnalysisMode::SkipEntryAnalysis`]), updates the
/// status bar with a summary, and opens `ImportContextDialog` inheriting any pending
/// [`EntryAnalysisMode`] from the pre-unpack dialog so disassembly only runs if confirmed.
/// On failure, clears any pending [`EntryAnalysisMode`] and displays the error in the status bar.
pub fn handle_unpack_complete(
    generation: u64,
    result: Result<UnpackResult, UnpackError>,
    core: &mut Core,
    ui_state: &mut UIState,
) {
    if generation != ui_state.unpack_generation {
        return;
    }
    let entry_mode = ui_state
        .pending_unpack_entry_mode
        .take()
        .unwrap_or_default();
    let dirty_authorized = ui_state.take_unpack_dirty_authorized(generation, &core.state);
    if core.state.is_dirty() && !dirty_authorized {
        ui_state.set_status_message("Unpack discarded: active document has unsaved edits");
        return;
    }
    match result {
        Ok(result) => {
            ui_state.bump_verify_generation();
            ui_state.invalidate_bitmap_cache();
            let outcome = core
                .state
                .apply_unpack_result_with_mode(&result, EntryAnalysisMode::SkipEntryAnalysis);
            core.view.reset_for_new_binary();
            navigation::perform_jump_to_address_no_history(
                &core.state,
                &mut core.view,
                outcome.entry_point,
            );
            ui_state.core = core.view.clone();
            ui_state.sync_core_to_tui();
            ui_state.set_status_message(outcome.summary);
            // Show import context dialog for system/origin/entry setup.
            let mut dialog = ImportContextDialog::new(ImportContextDialogParams {
                current_system: core.state.settings.system.as_str(),
                current_origin: outcome.start_addr,
                suggested_entry: Some(outcome.entry_point),
                suggested_system: None,
                entropy: None,
                packer_name: None,
                suggested_import_profile: core.state.import_profile,
                cartridge_hint: None,
            });
            dialog.entry_mode = entry_mode;
            ui_state.push_dialog(Box::new(dialog));
        }
        Err(e) => {
            ui_state.set_status_message(format!("Unpack failed: {e}"));
        }
    }
}

/// Processes one [`KeyEvent`] synchronously through the full TUI input-routing pipeline.
///
/// This function routes input through dialogs, the menu bar, inline Vim search, active views,
/// `Navigable` handlers, and global shortcuts.
/// It then runs `sync_views_before_render` and [`UIState::sync_tui_to_core`].
/// Integration tests call this headless entrypoint to verify keyboard shortcuts without a terminal backend.
pub fn process_key_event(core: &mut Core, ui_state: &mut UIState, key: KeyEvent) {
    let (event_tx, _event_rx) = mpsc::channel();
    let mut should_render = false;
    let _ = handle_key_event(key, core, ui_state, &event_tx, &mut should_render);
    if should_render {
        sync_views_before_render(&core.state, ui_state);
        ui_state.sync_tui_to_core();
        core.view = ui_state.core.clone();
    }
}

fn handle_key_event(
    key: KeyEvent,
    core: &mut Core,
    ui_state: &mut UIState,
    event_tx: &Sender<AppEvent>,
    should_render: &mut bool,
) -> EventOutcome {
    if key.kind != KeyEventKind::Press {
        return EventOutcome::Skip;
    }

    if !ui_state.dismiss_logo {
        ui_state.dismiss_logo = true;
    }
    *should_render = true;

    // Handle Active Dialog (Generic)
    if let Some(mut dialog) = ui_state.active_dialog.take() {
        let result = dialog.handle_input(key, &mut core.state, ui_state);
        apply_dialog_result(dialog, result, core, ui_state, event_tx, should_render);
        if ui_state.should_quit {
            return EventOutcome::Quit;
        }
    } else if ui_state.menu.active {
        let result = Menu.handle_input(key, &mut core.state, ui_state);
        if let WidgetResult::Action(action) = result {
            dispatch_menu_action(action, core, ui_state, event_tx);
        }
    } else if ui_state.vim_search_active {
        match key.code {
            KeyCode::Esc => {
                ui_state.vim_search_active = false;
                ui_state.set_status_message("Ready");
            }
            KeyCode::Enter => {
                // Commit the inline status-bar Vim search query (`'/'`) to `last_search_query`
                // and delegate execution to `Core` via `AppAction::FindNext` so inline search
                // and modal `Ctrl+F` search share the single `navigation_handler::perform_search`
                // implementation (including collapsed-block matching).
                ui_state.last_search_query = ui_state.vim_search_input.clone();
                ui_state.vim_search_active = false;
                dispatch_menu_action(AppAction::FindNext, core, ui_state, event_tx);
            }
            KeyCode::Char('u') if key.modifiers == KeyModifiers::CONTROL => {
                ui_state.vim_search_input.clear();
            }
            KeyCode::Char('w') if key.modifiers == KeyModifiers::CONTROL => {
                let trimmed = ui_state.vim_search_input.trim_end();
                let new_len = trimmed
                    .char_indices()
                    .rev()
                    .find(|(_, c)| c.is_whitespace())
                    .map_or(0, |(idx, ch)| idx + ch.len_utf8());
                ui_state.vim_search_input.truncate(new_len);
            }
            KeyCode::Up if key.modifiers.is_empty() => {
                if ui_state.vim_search_input.is_empty()
                    && !ui_state.core.last_search_query.is_empty()
                {
                    ui_state
                        .vim_search_input
                        .clone_from(&ui_state.core.last_search_query);
                }
            }
            KeyCode::Backspace => {
                if ui_state.vim_search_input.is_empty() {
                    ui_state.vim_search_active = false;
                    ui_state.set_status_message("Ready");
                } else {
                    ui_state.vim_search_input.pop();
                }
            }
            KeyCode::Char(c)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                ui_state.vim_search_input.push(c);
            }
            _ => {}
        }
    } else {
        handle_key_event_active_view(key, core, ui_state, event_tx);
    }

    if ui_state.should_quit {
        return EventOutcome::Quit;
    }

    EventOutcome::Continue
}

/// Applies the [`WidgetResult`] returned by an active modal dialog,
/// restoring or closing the dialog and promoting any queued dialog when it closes.
fn apply_dialog_result(
    dialog: Box<dyn Widget>,
    result: WidgetResult,
    core: &mut Core,
    ui_state: &mut UIState,
    event_tx: &Sender<AppEvent>,
    should_render: &mut bool,
) {
    match result {
        WidgetResult::Ignored => {
            ui_state.active_dialog = Some(dialog);
        }
        WidgetResult::Handled => {
            ui_state.active_dialog = Some(dialog);
            *should_render = true;
        }
        WidgetResult::Close => {
            *should_render = true;
            ui_state.promote_next_dialog();
        }
        WidgetResult::Action(action) => {
            if !action.closes_dialog() {
                ui_state.active_dialog = Some(dialog);
            }
            *should_render = true;
            dispatch_menu_action(action, core, ui_state, event_tx);
            ui_state.promote_next_dialog();
        }
    }
}

/// Returns a boxed [`Widget`] for `pane`.
fn active_pane_widget(pane: ActivePane) -> Box<dyn Widget> {
    match pane {
        ActivePane::Disassembly => Box::new(DisassemblyView),
        ActivePane::HexDump => Box::new(HexDumpView),
        ActivePane::Sprites => Box::new(SpritesView),
        ActivePane::Charset => Box::new(CharsetView),
        ActivePane::Bitmap => Box::new(BitmapView),
        ActivePane::Blocks => Box::new(BlocksView),
        ActivePane::Debugger => Box::new(DebuggerView),
    }
}

/// Delegates a key event to the active view or pane.
fn handle_key_event_active_view(
    key: KeyEvent,
    core: &mut Core,
    ui_state: &mut UIState,
    event_tx: &Sender<AppEvent>,
) {
    let mut active_view = active_pane_widget(ui_state.active_pane);

    match active_view.handle_input(key, &mut core.state, ui_state) {
        WidgetResult::Handled => {
            // Event handled, will render below
        }
        WidgetResult::Action(action) => {
            dispatch_menu_action(action, core, ui_state, event_tx);
        }
        WidgetResult::Ignored => {
            // Try global input handler
            handle_global_input(key, core, ui_state, event_tx);
        }
        WidgetResult::Close => {}
    }
}

// ---------------------------------------------------------------------------
// Mouse event handling
// ---------------------------------------------------------------------------

fn handle_mouse_event(
    mouse: MouseEvent,
    core: &mut Core,
    ui_state: &mut UIState,
    event_tx: &Sender<AppEvent>,
    should_render: &mut bool,
) -> EventOutcome {
    if !ui_state.dismiss_logo {
        ui_state.dismiss_logo = true;
        *should_render = true;
    }

    // Handle Active Dialog (Modal) - Capture all mouse events
    if let Some(dialog) = ui_state.active_dialog.take() {
        let outcome = handle_mouse_dialog(mouse, dialog, core, ui_state, event_tx, should_render);
        if ui_state.should_quit {
            return EventOutcome::Quit;
        }
        return outcome;
    }

    // No dialog active — route to menu bar or views
    handle_mouse_views(mouse, core, ui_state, event_tx, should_render);

    if ui_state.should_quit {
        return EventOutcome::Quit;
    }

    EventOutcome::Continue
}

/// Handles mouse events when a modal dialog is open.
fn handle_mouse_dialog(
    mouse: MouseEvent,
    mut dialog: Box<dyn Widget>,
    core: &mut Core,
    ui_state: &mut UIState,
    event_tx: &Sender<AppEvent>,
    should_render: &mut bool,
) -> EventOutcome {
    // Check for Close Button Click (Top-Right [x]) only once the active dialog has rendered bounds.
    if widget::is_close_button_click(ui_state.active_dialog_area, mouse) {
        let result = dialog.handle_close_click();
        if result == WidgetResult::Close {
            ui_state.set_status_message("Ready");
        }
        apply_dialog_result(dialog, result, core, ui_state, event_tx, should_render);
        return EventOutcome::Continue;
    }

    let result = dialog.handle_mouse(mouse, &mut core.state, ui_state);
    apply_dialog_result(dialog, result, core, ui_state, event_tx, should_render);

    EventOutcome::Continue
}

/// Handles mouse events against the menu bar and view panes when no dialog is active.
fn handle_mouse_views(
    mouse: MouseEvent,
    core: &mut Core,
    ui_state: &mut UIState,
    event_tx: &Sender<AppEvent>,
    should_render: &mut bool,
) {
    let col = mouse.column;
    let row = mouse.row;

    let menu_was_active = ui_state.menu.active;
    let mut widget_result = WidgetResult::Ignored;
    let is_inside = |rect: Rect, col: u16, row: u16| {
        col >= rect.x && col < rect.x + rect.width && row >= rect.y && row < rect.y + rect.height
    };

    if is_inside(ui_state.menu_area, col, row) || menu_was_active {
        widget_result = Menu.handle_mouse(mouse, &mut core.state, ui_state);

        // If the menu ignored a left click (e.g. click outside both bar and popup), close the menu.
        if !is_inside(ui_state.menu_area, col, row)
            && matches!(widget_result, WidgetResult::Ignored)
            && mouse.kind == MouseEventKind::Down(MouseButton::Left)
        {
            ui_state.menu.active = false;
            ui_state.menu.selected_item = None;
            widget_result = WidgetResult::Handled;
        }
    }

    let prev_active_pane = ui_state.active_pane;

    // While a dropdown menu was active on entry, keep mouse routing strictly modal so
    // pointer moves, wheel events, or non-left clicks never leak into background panes.
    if !menu_was_active && widget_result == WidgetResult::Ignored {
        if is_inside(ui_state.minimap_area, col, row) {
            widget_result = MinimapBar.handle_mouse(mouse, &mut core.state, ui_state);
        } else if is_inside(ui_state.disassembly_area, col, row) {
            ui_state.active_pane = ActivePane::Disassembly;
            widget_result = DisassemblyView.handle_mouse(mouse, &mut core.state, ui_state);
        } else if is_inside(ui_state.right_pane_area, col, row) {
            match ui_state.right_pane {
                RightPane::HexDump16 | RightPane::HexDump8 => {
                    ui_state.active_pane = ActivePane::HexDump;
                }
                RightPane::Sprites2Col | RightPane::Sprites1Col => {
                    ui_state.active_pane = ActivePane::Sprites;
                }
                RightPane::Charset8Col | RightPane::Charset4Col => {
                    ui_state.active_pane = ActivePane::Charset;
                }
                RightPane::Bitmap => {
                    ui_state.active_pane = ActivePane::Bitmap;
                }
                RightPane::Blocks => {
                    ui_state.active_pane = ActivePane::Blocks;
                }
                RightPane::Debugger => {
                    ui_state.active_pane = ActivePane::Debugger;
                }
                _ => {}
            }

            let mut active_view = active_pane_widget(ui_state.active_pane);
            widget_result = active_view.handle_mouse(mouse, &mut core.state, ui_state);
        }
    }

    if ui_state.active_pane != prev_active_pane {
        *should_render = true;
    }

    if matches!(
        widget_result,
        WidgetResult::Handled | WidgetResult::Action(_)
    ) {
        *should_render = true;
    }

    if let WidgetResult::Action(action) = widget_result {
        dispatch_menu_action(action, core, ui_state, event_tx);
    }
}

// ---------------------------------------------------------------------------
// Shared helper: dispatch an AppAction (de-duplicates ViceConnectAddress logic)
// ---------------------------------------------------------------------------

/// Routes an `AppAction` to the VICE connect flow or the generic menu handler.
fn dispatch_menu_action(
    action: AppAction,
    core: &mut Core,
    ui_state: &mut UIState,
    event_tx: &Sender<AppEvent>,
) {
    if let AppAction::ViceConnectAddress(addr) = action {
        if let Err(err) = connect_vice_client(&mut core.state, &addr, event_tx) {
            ui_state.set_status_message(err.to_string());
        }
    } else {
        if matches!(action, AppAction::ApplyOrigin(_)) {
            ui_state.invalidate_bitmap_cache();
        }
        handle_menu_action(core, ui_state, action, event_tx);
    }
}

// ---------------------------------------------------------------------------
// View synchronization (runs before each render)
// ---------------------------------------------------------------------------

/// Syncs right-pane views with the disassembly cursor position and updates menu availability.
fn sync_views_before_render(app_state: &AppState, ui_state: &mut UIState) {
    ui_state.cached_blocks_items = None;

    // Update menu availability
    let search_history = if ui_state.last_search_query.is_empty() {
        SearchHistory::Empty
    } else {
        SearchHistory::HasQuery
    };
    ui_state.menu.update_availability(
        app_state,
        ui_state.cursor_index,
        search_history,
        ui_state.active_pane,
    );

    // All sync logic only applies when the disassembly pane is active
    if ui_state.active_pane != ActivePane::Disassembly {
        return;
    }

    let Some(line) = app_state.disassembly.get(ui_state.cursor_index) else {
        return;
    };
    // Skip cursor sync on external equates (`$D020`), but still sync active selections and
    // clear stale companion anchors.
    let allow_cursor_sync = line.external_label_address.is_none();
    let cursor_offset = app_state.line_offset(line);
    let sync_target_addr = disassembly_line_sync_addr(app_state, line);
    let disassembly_selection = ui_state.selection_start;
    let disassembly_cursor = ui_state.cursor_index;

    // Sync Blocks view and retain `items` for `BlocksView::render` in the same frame.
    if ui_state.right_pane == RightPane::Blocks && app_state.system_config.sync_blocks_view {
        let items = app_state.blocks_view_items();
        if allow_cursor_sync {
            let index = match cursor_offset {
                Some(offset) => AppState::find_block_index_for_offset(&items, offset),
                None => sync_target_addr
                    .and_then(|addr| AppState::find_block_index_in_items(&items, addr)),
            };
            if let Some(index) = index {
                ui_state.blocks_list_state.select(Some(index));
            }
        }
        ui_state.cached_blocks_items = Some(items);
    }

    // Sync HexDump cursor and selection while preserving sub-instruction hex anchors.
    if matches!(
        ui_state.right_pane,
        RightPane::HexDump16 | RightPane::HexDump8
    ) && app_state.system_config.sync_hex_dump
    {
        sync_hex_pane_from_disassembly(app_state, &mut ui_state.core, sync_target_addr);
    }

    // Sync Charset view
    if matches!(
        ui_state.right_pane,
        RightPane::Charset8Col | RightPane::Charset4Col
    ) && app_state.system_config.sync_charset_view
    {
        let grid = AlignedGridRange::charset(app_state);
        sync_grid_pane_from_disassembly(
            app_state,
            disassembly_selection,
            disassembly_cursor,
            sync_target_addr,
            &grid,
            &mut ui_state.core.charset_cursor_index,
            &mut ui_state.core.charset_selection_start,
        );
    }

    // Sync Sprites view
    if matches!(
        ui_state.right_pane,
        RightPane::Sprites2Col | RightPane::Sprites1Col
    ) && app_state.system_config.sync_sprites_view
    {
        let grid = AlignedGridRange::sprites(app_state);
        sync_grid_pane_from_disassembly(
            app_state,
            disassembly_selection,
            disassembly_cursor,
            sync_target_addr,
            &grid,
            &mut ui_state.core.sprites_cursor_index,
            &mut ui_state.core.sprites_selection_start,
        );
    }

    // Sync Bitmap view
    if ui_state.right_pane == RightPane::Bitmap && app_state.system_config.sync_bitmap_view {
        let grid = AlignedGridRange::bitmap(app_state);
        sync_grid_pane_from_disassembly(
            app_state,
            disassembly_selection,
            disassembly_cursor,
            sync_target_addr,
            &grid,
            &mut ui_state.core.bitmap_cursor_index,
            &mut ui_state.core.bitmap_selection_start,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Theme;
    use crate::ui::dialog_jump_to_operand::JumpToOperandDialog;
    use crate::ui::dialog_keyboard_shortcut::ShortcutsDialog;
    use crossterm::event::KeyModifiers;
    use ratatui::backend::TestBackend;
    use ratatui::{Frame, Terminal};
    use regenerator2000_core::state::types::OperandJumpTarget;
    use regenerator2000_core::state::{
        Addr, Assembler, BlockType, Label, LabelKind, LabelType, Location,
    };
    use regenerator2000_core::vice::{ViceConnectionId, ViceEvent};
    use regenerator2000_unpacker::{
        BoundSource, ExitReason, UnpackError, UnpackReport, UnpackResult,
    };
    use std::net::TcpListener;
    use std::path::PathBuf;
    use std::time::Duration;

    fn sample_unpack_result() -> UnpackResult {
        let mut report = UnpackReport::new(
            ExitReason::WrittenCodeReached { pc: 0x080D },
            BoundSource::WriteDiff,
            BoundSource::PointerAfterRun { addr: 0x00AE },
            BoundSource::ExitPc,
        );
        report.find_depacker_instructions = 10;
        report.decompress_instructions = 32;
        let mut res = UnpackResult::new(vec![0xA9, 0x01, 0x60], 0x080D, 0x080F, 0x080D, report);
        res.dep_addr = 0x0334;
        res.instructions_executed = 42;
        res.packer = Some("byte_boozer2");
        res.packer_name = Some("ByteBoozer 2.0".to_string());
        res
    }

    #[test]
    fn status_line_shows_packer_and_exit_reason() {
        let mut core = Core::new();
        let mut ui_state = UIState::new(Theme::default());
        let unpack_result = sample_unpack_result();

        handle_unpack_complete(0, Ok(unpack_result), &mut core, &mut ui_state);

        let status = ui_state
            .status_message
            .as_deref()
            .expect("status_message must be set");
        assert!(
            status.contains("ByteBoozer 2.0"),
            "status message missing packer name: {status}"
        );
        assert!(
            status.contains("written_code($080D)"),
            "status message missing exit reason: {status}"
        );
    }

    #[test]
    fn unpack_complete_defers_disassembly_until_confirm_and_cancel_leaves_bytes_unexplored() {
        let mut core = Core::new();
        let mut ui_state = UIState::new(Theme::default());
        let unpack_result = sample_unpack_result();

        handle_unpack_complete(0, Ok(unpack_result), &mut core, &mut ui_state);

        assert!(
            core.state
                .block_types
                .iter()
                .all(|&block_type| block_type == BlockType::Undefined),
            "unpacked bytes should remain Undefined while the 2nd dialog is open"
        );
        assert!(
            !core
                .state
                .labels
                .values()
                .any(|labels| labels.iter().any(|label| label.name == "start")),
            "no 'start' label should exist before the 2nd dialog is confirmed"
        );
        assert!(
            core.state
                .disassembly
                .iter()
                .any(|line| line.mnemonic == ".byte"),
            "deferred disassembly should render .byte lines while the 2nd dialog is open"
        );
        assert!(
            !core
                .state
                .disassembly
                .iter()
                .any(|line| line.mnemonic == "lda" || line.mnemonic == "rts"),
            "no instructions should be disassembled before confirming the 2nd dialog"
        );

        let mut dialog = ui_state
            .active_dialog
            .take()
            .expect("2nd ImportContextDialog must be active");
        let outcome = dialog.handle_input(
            KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
            &mut core.state,
            &mut ui_state,
        );
        assert_eq!(outcome, WidgetResult::Close);
        assert!(
            core.state
                .block_types
                .iter()
                .all(|&block_type| block_type == BlockType::Undefined),
            "canceling the 2nd dialog should leave unpacked bytes Undefined"
        );
        assert!(
            !core
                .state
                .labels
                .values()
                .any(|labels| labels.iter().any(|label| label.name == "start")),
            "canceling the 2nd dialog should not add a 'start' label"
        );
    }

    #[test]
    fn unpack_failure_clears_pending_unpack_entry_mode() {
        let mut core = Core::new();
        let mut ui_state = UIState::new(Theme::default());
        ui_state.pending_unpack_entry_mode = Some(EntryAnalysisMode::SkipEntryAnalysis);

        handle_unpack_complete(0, Err(UnpackError::NoEntryPoint), &mut core, &mut ui_state);

        assert!(
            ui_state.pending_unpack_entry_mode.is_none(),
            "failed unpack must clear pending_unpack_entry_mode so future menu unpacks start fresh"
        );
        assert!(
            ui_state
                .status_message
                .as_deref()
                .is_some_and(|message| message.starts_with("Unpack failed:")),
            "failed unpack should display an 'Unpack failed:' status message, got {:?}",
            ui_state.status_message
        );
    }

    #[test]
    fn mouse_dialog_close_promotes_queued_dialog() {
        struct DummyDialog {
            mouse_result: Option<WidgetResult>,
        }
        impl Widget for DummyDialog {
            fn render(&self, _f: &mut Frame, _area: Rect, _app: &AppState, _ui: &mut UIState) {}
            fn handle_input(
                &mut self,
                _key: KeyEvent,
                _app: &mut AppState,
                _ui: &mut UIState,
            ) -> WidgetResult {
                WidgetResult::Ignored
            }
            fn handle_mouse(
                &mut self,
                _mouse: MouseEvent,
                _app: &mut AppState,
                _ui: &mut UIState,
            ) -> WidgetResult {
                self.mouse_result.take().unwrap_or(WidgetResult::Ignored)
            }
        }

        let mut core = Core::new();
        let mut ui_state = UIState::new(Theme::default());
        let (tx, _rx) = mpsc::channel();
        let mut should_render = false;

        // 1. Clicking [x] on the top-right border promotes the queued dialog.
        ui_state.push_dialog(Box::new(DummyDialog {
            mouse_result: Some(WidgetResult::Ignored),
        }));
        ui_state.push_dialog(Box::new(DummyDialog {
            mouse_result: Some(WidgetResult::Close),
        }));
        ui_state.push_dialog(Box::new(DummyDialog {
            mouse_result: Some(WidgetResult::Action(AppAction::FindNext)),
        }));
        assert_eq!(ui_state.dialog_queue.len(), 2);
        // Simulate DummyDialog #1 having been rendered with active bounds before clicking [x].
        ui_state.active_dialog_area = Rect::new(10, 5, 40, 10);

        let close_x_click = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 48,
            row: 5,
            modifiers: KeyModifiers::NONE,
        };
        let _ = handle_mouse_event(
            close_x_click,
            &mut core,
            &mut ui_state,
            &tx,
            &mut should_render,
        );
        assert!(ui_state.active_dialog.is_some());
        assert_eq!(ui_state.dialog_queue.len(), 1);

        // 2. Dialog returning WidgetResult::Close on mouse input promotes the next queued dialog.
        let body_click = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 20,
            row: 8,
            modifiers: KeyModifiers::NONE,
        };
        let _ = handle_mouse_event(
            body_click,
            &mut core,
            &mut ui_state,
            &tx,
            &mut should_render,
        );
        assert!(ui_state.active_dialog.is_some());
        assert_eq!(ui_state.dialog_queue.len(), 0);

        // 3. Dialog returning a closing WidgetResult::Action closes cleanly when queue is empty.
        let _ = handle_mouse_event(
            body_click,
            &mut core,
            &mut ui_state,
            &tx,
            &mut should_render,
        );
        assert!(ui_state.active_dialog.is_none());
    }

    #[test]
    fn sync_views_before_render_mirrors_cursor_and_selection_across_panes() {
        let mut app_state = AppState::new();
        app_state.set_origin(Addr(0x2000));
        app_state.raw_data = vec![0xEA; 0x2040];
        app_state.block_types = vec![BlockType::Code; app_state.raw_data.len()];
        app_state.labels.insert(
            Location::external_base(Addr(0xD020)),
            vec![Label {
                name: "VIC_BORDER".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::ExternalJump,
            }],
        );
        app_state.settings.all_labels = true;
        app_state.system_config.sync_charset_view = true;
        app_state.system_config.sync_sprites_view = true;
        app_state.system_config.sync_bitmap_view = true;
        app_state.disassemble();

        let mut ui_state = UIState::new(Theme::default());
        ui_state.active_pane = ActivePane::Disassembly;
        ui_state.cursor_index = app_state
            .line_index_containing_address(Addr(0x4010))
            .expect("line at $4010");

        ui_state.right_pane = RightPane::HexDump16;
        sync_views_before_render(&app_state, &mut ui_state);
        assert_eq!(ui_state.hex_cursor_index, (0x4010 - 0x2000) / 16);

        ui_state.right_pane = RightPane::Bitmap;
        sync_views_before_render(&app_state, &mut ui_state);
        assert_eq!(ui_state.bitmap_cursor_index, 1);

        // When sync_bitmap_view is false, Disassembly cursor movement leaves bitmap_cursor_index alone.
        app_state.system_config.sync_bitmap_view = false;
        ui_state.bitmap_cursor_index = 0;
        sync_views_before_render(&app_state, &mut ui_state);
        assert_eq!(ui_state.bitmap_cursor_index, 0);
        app_state.system_config.sync_bitmap_view = true;

        let sel_start_idx = app_state
            .line_index_containing_address(Addr(0x2008))
            .expect("line at $2008");
        ui_state.selection_start = Some(sel_start_idx);

        ui_state.right_pane = RightPane::Charset8Col;
        sync_views_before_render(&app_state, &mut ui_state);
        assert_eq!(ui_state.charset_selection_start, Some(1));
        assert_eq!(ui_state.charset_cursor_index, (0x4010 - 0x2000) / 8);

        ui_state.right_pane = RightPane::Sprites2Col;
        sync_views_before_render(&app_state, &mut ui_state);
        assert_eq!(ui_state.sprites_selection_start, Some(0));
        assert_eq!(ui_state.sprites_cursor_index, (0x4010 - 0x2000) / 64);

        ui_state.selection_start = None;
        sync_views_before_render(&app_state, &mut ui_state);
        assert_eq!(ui_state.sprites_selection_start, None);

        // External equate preamble lines must not overwrite right-pane cursors.
        let ext_idx = app_state
            .disassembly
            .iter()
            .position(|l| l.external_label_address == Some(Addr(0xD020)))
            .expect("external label line at $D020");
        ui_state.cursor_index = ext_idx;

        ui_state.hex_cursor_index = 2;
        ui_state.right_pane = RightPane::HexDump16;
        sync_views_before_render(&app_state, &mut ui_state);
        assert_eq!(ui_state.hex_cursor_index, 2);

        ui_state.charset_cursor_index = 3;
        ui_state.right_pane = RightPane::Charset8Col;
        sync_views_before_render(&app_state, &mut ui_state);
        assert_eq!(ui_state.charset_cursor_index, 3);

        ui_state.sprites_cursor_index = 4;
        ui_state.right_pane = RightPane::Sprites2Col;
        sync_views_before_render(&app_state, &mut ui_state);
        assert_eq!(ui_state.sprites_cursor_index, 4);

        ui_state.bitmap_cursor_index = 1;
        ui_state.right_pane = RightPane::Bitmap;
        sync_views_before_render(&app_state, &mut ui_state);
        assert_eq!(ui_state.bitmap_cursor_index, 1);
    }

    #[test]
    fn jump_to_operand_dialog_close_click_dismisses_and_promotes_queued_dialog() {
        let mut core = Core::new();
        let mut ui_state = UIState::new(Theme::default());
        ui_state.dismiss_logo = true;
        let (tx, _rx) = mpsc::channel();
        let mut should_render = false;

        let targets = vec![
            OperandJumpTarget::new(
                Addr(0x1010),
                "target_a".to_string(),
                Some("nop".to_string()),
            ),
            OperandJumpTarget::new(
                Addr(0x1020),
                "target_b".to_string(),
                Some("rts".to_string()),
            ),
        ];
        ui_state.push_dialog(Box::new(JumpToOperandDialog::new(Addr(0x1000), targets)));

        // Render once so `active_dialog_area` matches the real centered modal bounds.
        let backend = TestBackend::new(80, 24);
        let mut terminal = Terminal::new(backend).expect("create test terminal");
        terminal
            .draw(|f| ui(f, &core.state, &mut ui_state))
            .expect("draw jump-to-operand dialog");
        let dialog_area = ui_state.active_dialog_area;
        assert_ne!(dialog_area, Rect::default());

        // Queue a follow-up dialog behind `JumpToOperandDialog`.
        ui_state.push_dialog(Box::new(ShortcutsDialog::new()));
        assert_eq!(ui_state.dialog_queue.len(), 1);
        ui_state.set_status_message("Jump pending");

        // Clicking `[x]` on the top-right border resets status, drops the dialog, clears stale
        // modal bounds, and promotes the queued dialog.
        let close_click = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: dialog_area.right().saturating_sub(2),
            row: dialog_area.y,
            modifiers: KeyModifiers::NONE,
        };
        handle_mouse_event(
            close_click,
            &mut core,
            &mut ui_state,
            &tx,
            &mut should_render,
        );

        assert!(should_render);
        assert_eq!(ui_state.status_message.as_deref(), Some("Ready"));
        assert!(ui_state.active_dialog.is_some());
        assert_eq!(ui_state.dialog_queue.len(), 0);
        assert_eq!(ui_state.active_dialog_area, Rect::default());

        // Clicking the previous dialog's `[x]` coordinate before the newly promoted dialog renders
        // must not dismiss it prematurely.
        handle_mouse_event(
            close_click,
            &mut core,
            &mut ui_state,
            &tx,
            &mut should_render,
        );
        assert!(ui_state.active_dialog.is_some());
    }

    #[test]
    fn test_sync_views_before_render_direction_collapsed_wrapped_equates_and_hex() {
        // 1. Backward direction preservation across Tab (Sprites, Charset, Bitmap) + 1-item round-trip
        let mut app_state = AppState::new();
        app_state.set_origin(Addr(0x2000));
        app_state.raw_data = vec![0xEA; 0x4200];
        app_state.block_types = vec![BlockType::Code; 0x4200];
        app_state.system_config.sync_sprites_view = true;
        app_state.system_config.sync_charset_view = true;
        app_state.system_config.sync_bitmap_view = true;
        app_state.disassemble();

        let mut ui_state = UIState::new(Theme::default());
        ui_state.active_pane = ActivePane::Disassembly;

        // Sprites backward 2-item ($20BF -> $2000 -> Some(2), 0) and ($20BF -> $2040 -> Some(2), 1)
        let index_2000 = app_state
            .line_index_containing_address(Addr(0x2000))
            .expect("$2000");
        let index_2040 = app_state
            .line_index_containing_address(Addr(0x2040))
            .expect("$2040");
        let index_20bf = app_state
            .line_index_containing_address(Addr(0x20BF))
            .expect("$20BF");
        let index_203f = app_state
            .line_index_containing_address(Addr(0x203F))
            .expect("$203F");
        ui_state.right_pane = RightPane::Sprites2Col;
        ui_state.selection_start = Some(index_20bf);
        ui_state.cursor_index = index_2000;
        sync_views_before_render(&app_state, &mut ui_state);
        assert_eq!(ui_state.sprites_selection_start, Some(2));
        assert_eq!(ui_state.sprites_cursor_index, 0);

        ui_state.cursor_index = index_2040;
        sync_views_before_render(&app_state, &mut ui_state);
        assert_eq!(ui_state.sprites_selection_start, Some(2));
        assert_eq!(ui_state.sprites_cursor_index, 1);

        // Single-item Sprites round-trip ($203F -> $2000 => (Some(0), 0))
        ui_state.selection_start = Some(index_203f);
        ui_state.cursor_index = index_2000;
        sync_views_before_render(&app_state, &mut ui_state);
        assert_eq!(ui_state.sprites_selection_start, Some(0));
        assert_eq!(ui_state.sprites_cursor_index, 0);

        // Charset backward ($2017 Char 2 -> $2008 Char 1)
        let index_2008 = app_state
            .line_index_containing_address(Addr(0x2008))
            .expect("$2008");
        let index_2017 = app_state
            .line_index_containing_address(Addr(0x2017))
            .expect("$2017");
        ui_state.right_pane = RightPane::Charset8Col;
        ui_state.selection_start = Some(index_2017);
        ui_state.cursor_index = index_2008;
        sync_views_before_render(&app_state, &mut ui_state);
        assert_eq!(ui_state.charset_selection_start, Some(2));
        assert_eq!(ui_state.charset_cursor_index, 1);

        // Bitmap backward ($5F3F Bitmap 1 -> $2000 Bitmap 0) and 1-item ($3F3F -> $2000)
        let index_5f3f = app_state
            .line_index_containing_address(Addr(0x5F3F))
            .expect("$5F3F");
        let index_3f3f = app_state
            .line_index_containing_address(Addr(0x3F3F))
            .expect("$3F3F");
        ui_state.right_pane = RightPane::Bitmap;
        ui_state.selection_start = Some(index_5f3f);
        ui_state.cursor_index = index_2000;
        sync_views_before_render(&app_state, &mut ui_state);
        assert_eq!(ui_state.bitmap_selection_start, Some(1));
        assert_eq!(ui_state.bitmap_cursor_index, 0);

        ui_state.selection_start = Some(index_3f3f);
        ui_state.cursor_index = index_2000;
        sync_views_before_render(&app_state, &mut ui_state);
        assert_eq!(ui_state.bitmap_selection_start, Some(0));
        assert_eq!(ui_state.bitmap_cursor_index, 0);

        // 2. Collapsed block mirroring: (0, 127) ($2000..=$207F) maps to 2 sprites (0..=1)
        let mut collapsed_state = AppState::new();
        collapsed_state.set_origin(Addr(0x2000));
        collapsed_state.raw_data = vec![0xEA; 256];
        collapsed_state.block_types = vec![BlockType::Code; 256];
        collapsed_state.collapsed_blocks.push((0, 127));
        collapsed_state.system_config.sync_sprites_view = true;
        collapsed_state.disassemble();
        let collapsed_index = collapsed_state
            .disassembly
            .iter()
            .position(|l| l.is_collapsed && l.address == Addr(0x2000))
            .expect("collapsed block at $2000");
        ui_state.right_pane = RightPane::Sprites2Col;
        ui_state.selection_start = Some(collapsed_index);
        ui_state.cursor_index = collapsed_index;
        sync_views_before_render(&collapsed_state, &mut ui_state);
        assert_eq!(ui_state.sprites_selection_start, Some(0));
        assert_eq!(ui_state.sprites_cursor_index, 1);

        // 3. Wrapped binary $FFFE..=$0001 collapsed block
        let mut wrapped_state = AppState::new();
        wrapped_state.set_origin(Addr(0xFFFE));
        wrapped_state.raw_data = vec![0xEA; 4];
        wrapped_state.block_types = vec![BlockType::Undefined; 4];
        wrapped_state.collapsed_blocks.push((0, 3));
        wrapped_state.system_config.sync_sprites_view = true;
        wrapped_state.disassemble();
        let wrapped_index = wrapped_state
            .disassembly
            .iter()
            .position(|l| l.is_collapsed && l.address == Addr(0xFFFE))
            .expect("collapsed block at $FFFE");
        ui_state.right_pane = RightPane::Sprites2Col;
        ui_state.sprites_cursor_index = 5;
        ui_state.sprites_selection_start = Some(5);
        ui_state.selection_start = Some(wrapped_index);
        ui_state.cursor_index = wrapped_index;
        sync_views_before_render(&wrapped_state, &mut ui_state);
        assert_eq!(ui_state.sprites_selection_start, Some(0));
        assert_eq!(ui_state.sprites_cursor_index, 0);

        // 4. External equates $D020, $0000 preamble, and closing `}` exclusion + allow_cursor_sync
        let mut equate_state = AppState::new();
        equate_state.set_origin(Addr(0x2000));
        equate_state.raw_data = vec![0xEA; 0x200];
        equate_state.block_types = vec![BlockType::Code; 0x200];
        equate_state.settings.assembler = Assembler::Kick;
        equate_state.settings.all_labels = true;
        equate_state.labels.insert(
            Location::external_base(Addr(0xD020)),
            vec![Label {
                name: "VIC_BORDER".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::ExternalJump,
            }],
        );
        equate_state.annotations.update(Location::Offset(0), |e| {
            e.scope = Some(0x3F);
        });
        equate_state.system_config.sync_blocks_view = true;
        equate_state.system_config.sync_hex_dump = true;
        equate_state.system_config.sync_charset_view = true;
        equate_state.system_config.sync_sprites_view = true;
        equate_state.system_config.sync_bitmap_view = true;
        equate_state.disassemble();

        let external_index = equate_state
            .disassembly
            .iter()
            .position(|l| l.external_label_address == Some(Addr(0xD020)))
            .expect("$D020 external line");
        let preamble_index = equate_state
            .disassembly
            .iter()
            .position(|l| {
                l.address == Addr(0x0000)
                    && l.bytes.is_empty()
                    && !l.is_collapsed
                    && l.external_label_address.is_none()
            })
            .expect("$0000 preamble line");
        let close_brace_index = equate_state
            .disassembly
            .iter()
            .position(|l| l.address == Addr(0x2040) && l.mnemonic == "}" && l.bytes.is_empty())
            .expect("closing } scope line at $2040");
        let equate_2000 = equate_state
            .disassembly
            .iter()
            .position(|l| l.address == Addr(0x2000) && !l.bytes.is_empty())
            .expect("code line at $2000");
        let equate_207f = equate_state
            .disassembly
            .iter()
            .position(|l| l.address == Addr(0x207F) && !l.bytes.is_empty())
            .expect("code line at $207F");

        // 4a. Cursor on $D020 with selection_start = None: keep cursors, clear stale selections, cache Blocks
        ui_state.selection_start = None;
        ui_state.cursor_index = external_index;
        ui_state.hex_cursor_index = 7;
        ui_state.hex_col_cursor = 3;
        ui_state.hex_selection_start = Some(1);
        ui_state.hex_selection_start_col = 4;
        ui_state.sprites_cursor_index = 4;
        ui_state.sprites_selection_start = Some(2);
        ui_state.charset_cursor_index = 9;
        ui_state.charset_selection_start = Some(3);
        ui_state.bitmap_cursor_index = 1;
        ui_state.bitmap_selection_start = Some(0);
        ui_state.blocks_list_state.select(Some(1));

        ui_state.right_pane = RightPane::Blocks;
        sync_views_before_render(&equate_state, &mut ui_state);
        assert!(ui_state.cached_blocks_items.is_some());
        assert_eq!(ui_state.blocks_list_state.selected(), Some(1));

        ui_state.right_pane = RightPane::HexDump16;
        sync_views_before_render(&equate_state, &mut ui_state);
        assert_eq!(ui_state.hex_cursor_index, 7);
        assert_eq!(ui_state.hex_col_cursor, 3);
        assert_eq!(ui_state.hex_selection_start, None);
        assert_eq!(ui_state.hex_selection_start_col, 0);

        ui_state.right_pane = RightPane::Sprites2Col;
        sync_views_before_render(&equate_state, &mut ui_state);
        assert_eq!(ui_state.sprites_cursor_index, 4);
        assert_eq!(ui_state.sprites_selection_start, None);

        ui_state.right_pane = RightPane::Charset8Col;
        sync_views_before_render(&equate_state, &mut ui_state);
        assert_eq!(ui_state.charset_cursor_index, 9);
        assert_eq!(ui_state.charset_selection_start, None);

        ui_state.right_pane = RightPane::Bitmap;
        sync_views_before_render(&equate_state, &mut ui_state);
        assert_eq!(ui_state.bitmap_cursor_index, 1);
        assert_eq!(ui_state.bitmap_selection_start, None);

        // 4b. Selection from $D020 to $207F (and reversed $207F to $D020) mirrors only in-binary (0, 1) / (1, 0)
        ui_state.right_pane = RightPane::Sprites2Col;
        ui_state.selection_start = Some(external_index);
        ui_state.cursor_index = equate_207f;
        sync_views_before_render(&equate_state, &mut ui_state);
        assert_eq!(ui_state.sprites_selection_start, Some(0));
        assert_eq!(ui_state.sprites_cursor_index, 1);

        ui_state.selection_start = Some(equate_207f);
        ui_state.cursor_index = external_index;
        sync_views_before_render(&equate_state, &mut ui_state);
        assert_eq!(ui_state.sprites_selection_start, Some(1));
        assert_eq!(ui_state.sprites_cursor_index, 0);

        // 4c. Selection covering ONLY $0000 preamble + $D020 external equates clears stale selections
        ui_state.selection_start = Some(preamble_index);
        ui_state.cursor_index = external_index;
        ui_state.sprites_selection_start = Some(1);
        ui_state.right_pane = RightPane::Sprites2Col;
        sync_views_before_render(&equate_state, &mut ui_state);
        assert_eq!(ui_state.sprites_selection_start, None);

        ui_state.charset_selection_start = Some(1);
        ui_state.right_pane = RightPane::Charset8Col;
        sync_views_before_render(&equate_state, &mut ui_state);
        assert_eq!(ui_state.charset_selection_start, None);

        ui_state.bitmap_selection_start = Some(0);
        ui_state.right_pane = RightPane::Bitmap;
        sync_views_before_render(&equate_state, &mut ui_state);
        assert_eq!(ui_state.bitmap_selection_start, None);

        // 4d. Selection from $2000 to closing `}` at $2040 stays within Sprite 0 (no 1-byte spill)
        ui_state.right_pane = RightPane::Sprites2Col;
        ui_state.selection_start = Some(equate_2000);
        ui_state.cursor_index = close_brace_index;
        sync_views_before_render(&equate_state, &mut ui_state);
        assert_eq!(ui_state.sprites_selection_start, Some(0));
        assert_eq!(ui_state.sprites_cursor_index, 0);

        // 5. HexDump across Tab (sync_hex_dump = true)
        let mut hex_state = AppState::new();
        hex_state.set_origin(Addr(0x0800));
        // $0800..$0803: 4 NOPs, $0804..$0806: JSR $0810, $0807: RTS.
        hex_state.raw_data = vec![0xEA, 0xEA, 0xEA, 0xEA, 0x20, 0x10, 0x08, 0x60];
        hex_state.block_types = vec![BlockType::Code; 8];
        hex_state.system_config.sync_hex_dump = true;
        hex_state.disassemble();
        let line_0804 = hex_state
            .line_index_containing_address(Addr(0x0804))
            .expect("JSR at $0804");

        // 5a. selection_start.is_none() clears stale hex_selection_start + col and syncs cursor
        ui_state.active_pane = ActivePane::Disassembly;
        ui_state.right_pane = RightPane::HexDump16;
        ui_state.dismiss_logo = true;
        ui_state.selection_start = None;
        ui_state.cursor_index = line_0804;
        ui_state.hex_selection_start = Some(1);
        ui_state.hex_selection_start_col = 5;
        sync_views_before_render(&hex_state, &mut ui_state);
        assert_eq!(ui_state.hex_selection_start, None);
        assert_eq!(ui_state.hex_selection_start_col, 0);
        assert_eq!(ui_state.hex_cursor_index, 0);
        assert_eq!(ui_state.hex_col_cursor, 4);

        // 5b. selection_start.is_some() preserves sub-instruction hex anchors across sync & render
        ui_state.selection_start = Some(line_0804);
        ui_state.cursor_index = line_0804;
        ui_state.hex_selection_start = Some(0);
        ui_state.hex_selection_start_col = 4;
        ui_state.hex_cursor_index = 0;
        ui_state.hex_col_cursor = 5;
        sync_views_before_render(&hex_state, &mut ui_state);
        let backend = TestBackend::new(120, 30);
        let mut terminal = Terminal::new(backend).expect("create test terminal for hex sync test");
        terminal
            .draw(|f| ui(f, &hex_state, &mut ui_state))
            .expect("draw UI for hex sync test");
        assert_eq!(ui_state.hex_selection_start, Some(0));
        assert_eq!(ui_state.hex_selection_start_col, 4);
        assert_eq!(ui_state.hex_cursor_index, 0);
        assert_eq!(ui_state.hex_col_cursor, 5);

        // 5c. Extending Disassembly selection past $0804 updates HexDump from sub-instruction bounds.
        let line_0807 = hex_state
            .line_index_containing_address(Addr(0x0807))
            .expect("RTS at $0807");
        ui_state.selection_start = Some(line_0804);
        ui_state.cursor_index = line_0807;
        sync_views_before_render(&hex_state, &mut ui_state);
        assert_eq!(ui_state.hex_selection_start, Some(0));
        assert_eq!(ui_state.hex_selection_start_col, 4);
        assert_eq!(ui_state.hex_cursor_index, 0);
        assert_eq!(ui_state.hex_col_cursor, 7);

        // 5d. Fresh Disassembly selection ($0800..=$0806) mirrors into HexDump when no hex anchor exists.
        let line_0800 = hex_state
            .line_index_containing_address(Addr(0x0800))
            .expect("NOP at $0800");
        ui_state.hex_selection_start = None;
        ui_state.hex_selection_start_col = 0;
        ui_state.selection_start = Some(line_0800);
        ui_state.cursor_index = line_0804;
        sync_views_before_render(&hex_state, &mut ui_state);
        assert_eq!(ui_state.hex_selection_start, Some(0));
        assert_eq!(ui_state.hex_selection_start_col, 0);
        assert_eq!(ui_state.hex_cursor_index, 0);
        assert_eq!(ui_state.hex_col_cursor, 6);
    }

    #[test]
    fn test_sprites_and_charset_mouse_shift_click_and_drag_sync() {
        let mut core = Core::new();
        core.state
            .load_binary(Addr(0x0800), vec![0xEA; 256])
            .expect("load binary fixture");
        core.state.block_types = vec![BlockType::Undefined; 256];
        core.state.disassemble();

        let mut ui_state = UIState::new(Theme::default());
        ui_state.dismiss_logo = true;
        let (tx, _rx) = mpsc::channel();
        let mut should_render = false;

        let backend = TestBackend::new(120, 40);
        let mut terminal = Terminal::new(backend).expect("create test terminal for mouse sync");

        // --- Sprites2Col ---
        ui_state.right_pane = RightPane::Sprites2Col;
        terminal
            .draw(|f| ui(f, &core.state, &mut ui_state))
            .expect("draw sprites pane");
        let sprite_area = ui_state.right_pane_area;

        // 1. Plain Left-Click on Sprite 1 (column 2): Tier 1 passive focus on $0840
        let click_sprite_1 = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: sprite_area.x + 1 + 30,
            row: sprite_area.y + 2,
            modifiers: KeyModifiers::NONE,
        };
        handle_mouse_event(
            click_sprite_1,
            &mut core,
            &mut ui_state,
            &tx,
            &mut should_render,
        );
        assert_eq!(ui_state.active_pane, ActivePane::Sprites);
        assert_eq!(ui_state.sprites_cursor_index, 1);
        assert_eq!(ui_state.sprites_selection_start, None);
        assert_eq!(ui_state.selection_start, None);
        assert_eq!(
            core.state.disassembly[ui_state.cursor_index].address,
            Addr(0x0840)
        );

        // 2. Shift+Click on Sprite 1 itself: 1-item Tier 2 selection ($0840..=$087F, 64 bytes)
        let shift_click_sprite_1 = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: sprite_area.x + 1 + 30,
            row: sprite_area.y + 2,
            modifiers: KeyModifiers::SHIFT,
        };
        handle_mouse_event(
            shift_click_sprite_1,
            &mut core,
            &mut ui_state,
            &tx,
            &mut should_render,
        );
        assert_eq!(ui_state.sprites_selection_start, Some(1));
        assert_eq!(ui_state.sprites_cursor_index, 1);
        assert_eq!(
            core.state.disassembly[ui_state.cursor_index].address,
            Addr(0x0840)
        );
        assert_eq!(
            core.state.disassembly[ui_state
                .selection_start
                .expect("selection_start set for single-sprite Shift+Click")]
            .address,
            Addr(0x087F)
        );

        // 3. Mouse Down(Left) on Sprite 0 -> Drag(Left) to Sprite 1 ($0800..=$087F, 128 bytes)
        let down_sprite_0 = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: sprite_area.x + 2,
            row: sprite_area.y + 2,
            modifiers: KeyModifiers::NONE,
        };
        handle_mouse_event(
            down_sprite_0,
            &mut core,
            &mut ui_state,
            &tx,
            &mut should_render,
        );
        assert_eq!(ui_state.sprites_selection_start, None);
        assert_eq!(ui_state.sprites_cursor_index, 0);

        let drag_sprite_1 = MouseEvent {
            kind: MouseEventKind::Drag(MouseButton::Left),
            column: sprite_area.x + 1 + 30,
            row: sprite_area.y + 2,
            modifiers: KeyModifiers::NONE,
        };
        handle_mouse_event(
            drag_sprite_1,
            &mut core,
            &mut ui_state,
            &tx,
            &mut should_render,
        );
        assert_eq!(ui_state.sprites_selection_start, Some(0));
        assert_eq!(ui_state.sprites_cursor_index, 1);
        assert_eq!(
            core.state.disassembly[ui_state
                .selection_start
                .expect("selection_start set for sprite drag")]
            .address,
            Addr(0x0800)
        );
        assert_eq!(
            core.state.disassembly[ui_state.cursor_index].address,
            Addr(0x087F)
        );

        // --- Charset8Col ---
        ui_state.right_pane = RightPane::Charset8Col;
        ui_state.active_pane = ActivePane::Charset;
        ui_state.charset_cursor_index = 0;
        ui_state.charset_selection_start = None;
        terminal
            .draw(|f| ui(f, &core.state, &mut ui_state))
            .expect("draw charset pane");
        let charset_area = ui_state.right_pane_area;

        // 4. Plain Left-Click on Char 0 -> Shift+Click on Char 1 (y+2 skips bank header row)
        let click_char_0 = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: charset_area.x + 2,
            row: charset_area.y + 2,
            modifiers: KeyModifiers::NONE,
        };
        handle_mouse_event(
            click_char_0,
            &mut core,
            &mut ui_state,
            &tx,
            &mut should_render,
        );
        assert_eq!(ui_state.charset_cursor_index, 0);
        assert_eq!(ui_state.charset_selection_start, None);

        let shift_click_char_1 = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: charset_area.x + 1 + 10,
            row: charset_area.y + 2,
            modifiers: KeyModifiers::SHIFT,
        };
        handle_mouse_event(
            shift_click_char_1,
            &mut core,
            &mut ui_state,
            &tx,
            &mut should_render,
        );
        assert_eq!(ui_state.charset_selection_start, Some(0));
        assert_eq!(ui_state.charset_cursor_index, 1);
        assert_eq!(
            core.state.disassembly[ui_state
                .selection_start
                .expect("selection_start set for charset Shift+Click")]
            .address,
            Addr(0x0800)
        );
        assert_eq!(
            core.state.disassembly[ui_state.cursor_index].address,
            Addr(0x080F)
        );

        // 5. Plain Left-Click on Char 1 -> Drag(Left) to Char 0 (backward 2-char selection)
        let click_char_1 = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: charset_area.x + 1 + 10,
            row: charset_area.y + 2,
            modifiers: KeyModifiers::NONE,
        };
        handle_mouse_event(
            click_char_1,
            &mut core,
            &mut ui_state,
            &tx,
            &mut should_render,
        );
        assert_eq!(ui_state.charset_cursor_index, 1);
        assert_eq!(ui_state.charset_selection_start, None);

        // Shift+Click on Char 1 itself -> 1-item Tier 2 selection ($0808..=$080F, 8 bytes)
        handle_mouse_event(
            shift_click_char_1,
            &mut core,
            &mut ui_state,
            &tx,
            &mut should_render,
        );
        assert_eq!(ui_state.charset_selection_start, Some(1));
        assert_eq!(ui_state.charset_cursor_index, 1);
        assert_eq!(
            core.state.disassembly[ui_state.cursor_index].address,
            Addr(0x0808)
        );
        assert_eq!(
            core.state.disassembly[ui_state
                .selection_start
                .expect("selection_start set for single-char Shift+Click")]
            .address,
            Addr(0x080F)
        );

        // Drag(Left) from Char 1 back to Char 0 -> backward 2-char ($0800..=$080F)
        handle_mouse_event(
            click_char_1,
            &mut core,
            &mut ui_state,
            &tx,
            &mut should_render,
        );
        let drag_char_0 = MouseEvent {
            kind: MouseEventKind::Drag(MouseButton::Left),
            column: charset_area.x + 2,
            row: charset_area.y + 2,
            modifiers: KeyModifiers::NONE,
        };
        handle_mouse_event(
            drag_char_0,
            &mut core,
            &mut ui_state,
            &tx,
            &mut should_render,
        );
        assert_eq!(ui_state.charset_selection_start, Some(1));
        assert_eq!(ui_state.charset_cursor_index, 0);
        assert_eq!(
            core.state.disassembly[ui_state.cursor_index].address,
            Addr(0x0800)
        );
        assert_eq!(
            core.state.disassembly[ui_state
                .selection_start
                .expect("selection_start set for backward charset drag")]
            .address,
            Addr(0x080F)
        );
    }

    fn recv_vice_event(receiver: &Receiver<AppEvent>) -> (ViceConnectionId, ViceEvent) {
        match receiver
            .recv_timeout(Duration::from_secs(2))
            .expect("receive VICE event before timeout")
        {
            AppEvent::Vice {
                connection_id,
                event,
            } => (connection_id, event),
            _ => panic!("expected AppEvent::Vice"),
        }
    }

    #[test]
    fn vice_remote_disconnect_updates_menu_availability_and_allows_reconnect() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind test TCP listener");
        let address = listener
            .local_addr()
            .expect("read listener local address")
            .to_string();

        let mut core = Core::new();
        core.state
            .load_binary(Addr(0x0801), vec![0xEA; 16])
            .expect("load test binary");
        let mut ui_state = UIState::new(Theme::default());
        let (tx, rx) = mpsc::channel::<AppEvent>();

        // 1. Connect to VICE and verify dump_address survives connection setup.
        core.state.vice_state.dump_address = Some(0xD000);
        dispatch_menu_action(
            AppAction::ViceConnectAddress(address.clone()),
            &mut core,
            &mut ui_state,
            &tx,
        );
        assert_eq!(core.state.vice_state.dump_address, Some(0xD000));
        let (server_stream, _) = listener.accept().expect("accept first VICE connection");
        let (connection_id, event) = recv_vice_event(&rx);
        assert_eq!(event, ViceEvent::Connected);
        handle_vice_event(connection_id, event, &mut core.state, &mut ui_state);
        sync_views_before_render(&core.state, &mut ui_state);

        let debugger_category_index = ui_state
            .menu
            .categories
            .iter()
            .position(|category| category.name == "Debugger")
            .expect("Debugger menu category must exist");
        let item_disabled = |ui_state: &UIState, action: AppAction| -> bool {
            ui_state.menu.categories[debugger_category_index]
                .items
                .iter()
                .find(|item| item.action.as_ref() == Some(&action))
                .unwrap_or_else(|| panic!("missing menu item for {action:?}"))
                .disabled
        };

        assert!(item_disabled(&ui_state, AppAction::ViceConnect));
        assert!(!item_disabled(&ui_state, AppAction::ViceDisconnect));
        assert!(!item_disabled(&ui_state, AppAction::ViceContinue));

        // 2. Resume execution (F9).
        dispatch_menu_action(AppAction::ViceContinue, &mut core, &mut ui_state, &tx);
        sync_views_before_render(&core.state, &mut ui_state);
        assert!(core.state.vice_state.running);
        assert!(item_disabled(&ui_state, AppAction::ViceConnect));
        assert!(!item_disabled(&ui_state, AppAction::ViceDisconnect));
        assert!(item_disabled(&ui_state, AppAction::ViceContinue));
        assert!(item_disabled(&ui_state, AppAction::ViceStep));

        // Open the Debugger menu on "Disconnect from VICE" before VICE exits.
        ui_state.menu.active = true;
        ui_state.menu.selected_category = debugger_category_index;
        ui_state.menu.select_first_enabled_item();
        assert_eq!(ui_state.menu.selected_item, Some(1));

        // 3. Close the server socket to simulate a VICE exit.
        drop(server_stream);

        let (disconnect_id, disconnect_event) = recv_vice_event(&rx);
        assert_eq!(disconnect_id, connection_id);
        assert!(matches!(disconnect_event, ViceEvent::Disconnected(_)));
        handle_vice_event(
            disconnect_id,
            disconnect_event,
            &mut core.state,
            &mut ui_state,
        );
        sync_views_before_render(&core.state, &mut ui_state);

        assert!(!core.state.is_vice_connected());
        assert!(core.state.vice_client.is_none());
        assert!(!core.state.vice_state.connected);
        assert!(!core.state.vice_state.running);

        assert!(!item_disabled(&ui_state, AppAction::ViceConnect));
        for item in &ui_state.menu.categories[debugger_category_index].items {
            if item.is_separator || item.action.as_ref() == Some(&AppAction::ViceConnect) {
                continue;
            }
            assert!(
                item.disabled,
                "menu item '{}' must be disabled after disconnect",
                item.name
            );
        }
        assert_eq!(ui_state.menu.selected_item, Some(0));

        // 4. Reconnect to VICE.
        dispatch_menu_action(
            AppAction::ViceConnectAddress(address),
            &mut core,
            &mut ui_state,
            &tx,
        );
        let (_second_server, _) = listener.accept().expect("accept second VICE connection");
        let (second_connection_id, second_event) = recv_vice_event(&rx);
        assert!(
            second_connection_id > connection_id,
            "expected second connection ID ({second_connection_id:?}) to exceed first ({connection_id:?})"
        );
        assert_eq!(second_event, ViceEvent::Connected);
        handle_vice_event(
            second_connection_id,
            second_event,
            &mut core.state,
            &mut ui_state,
        );
        sync_views_before_render(&core.state, &mut ui_state);

        assert!(core.state.is_vice_connected());
        assert!(item_disabled(&ui_state, AppAction::ViceConnect));
        assert!(!item_disabled(&ui_state, AppAction::ViceDisconnect));
    }

    #[test]
    fn vice_stale_connection_events_are_ignored_after_disconnect_and_reconnect() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind test TCP listener");
        let address = listener
            .local_addr()
            .expect("read listener local address")
            .to_string();

        let mut core = Core::new();
        core.state
            .load_binary(Addr(0x0801), vec![0xEA; 16])
            .expect("load test binary");
        let mut ui_state = UIState::new(Theme::default());
        let (tx, rx) = mpsc::channel::<AppEvent>();

        // Connect session 1.
        dispatch_menu_action(
            AppAction::ViceConnectAddress(address.clone()),
            &mut core,
            &mut ui_state,
            &tx,
        );
        let (_first_server, _) = listener.accept().expect("accept session 1");
        let first_id = core
            .state
            .vice_client
            .as_ref()
            .expect("first client attached")
            .connection_id();
        let _ = recv_vice_event(&rx);

        // Disconnect session 1 manually.
        handle_menu_action(&mut core, &mut ui_state, AppAction::ViceDisconnect, &tx);
        assert!(!core.state.is_vice_connected());

        // Ignore a stale Connected event from session 1.
        handle_vice_event(
            first_id,
            ViceEvent::Connected,
            &mut core.state,
            &mut ui_state,
        );
        assert!(!core.state.is_vice_connected());
        assert!(!core.state.vice_state.connected);

        // Connect session 2.
        dispatch_menu_action(
            AppAction::ViceConnectAddress(address),
            &mut core,
            &mut ui_state,
            &tx,
        );
        let (_second_server, _) = listener.accept().expect("accept session 2");
        let second_id = core
            .state
            .vice_client
            .as_ref()
            .expect("second client attached")
            .connection_id();
        assert!(
            second_id > first_id,
            "expected second connection ID ({second_id:?}) to exceed first ({first_id:?})"
        );

        handle_vice_event(
            second_id,
            ViceEvent::Connected,
            &mut core.state,
            &mut ui_state,
        );
        assert_eq!(
            ui_state.status_message.as_deref(),
            Some("Connected to VICE Monitor")
        );

        // Ignore a stale Disconnected event from session 1 so session 2 and the status stay unchanged.
        handle_vice_event(
            first_id,
            ViceEvent::Disconnected("Connection closed".to_string()),
            &mut core.state,
            &mut ui_state,
        );
        assert!(core.state.is_vice_connected());
        assert!(core.state.is_active_vice_connection(second_id));
        assert_eq!(
            ui_state.status_message.as_deref(),
            Some("Connected to VICE Monitor")
        );
    }

    #[test]
    fn test_sync_right_pane_uses_physical_address_and_offset_blocks_for_relocated_line() {
        use regenerator2000_core::state::{AddressRegion, BlockItem, RegionId, RegionKind};

        let mut app_state = AppState::new();
        app_state
            .load_binary(Addr(0x0800), vec![0xEA; 32])
            .expect("load 32-byte fixture");
        app_state.block_types = vec![BlockType::Code; 32];
        app_state
            .create_add_region_command(AddressRegion {
                id: RegionId(1),
                file_start: 16,
                file_end: 24,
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
        app_state.disassemble();

        let r1_idx = app_state
            .line_index_containing_offset(16)
            .expect("R1 line at offset 16");
        let mut ui_state = UIState::new(Theme::default());
        ui_state.cursor_index = r1_idx;
        app_state.system_config.sync_hex_dump = true;
        app_state.system_config.sync_blocks_view = true;

        // HexDump sync must map R1 offset 16 to physical $0810 (row 1, col 0), not runtime $0334.
        ui_state.right_pane = RightPane::HexDump16;
        sync_views_before_render(&app_state, &mut ui_state);
        assert_eq!(ui_state.hex_cursor_index, 1);
        assert_eq!(ui_state.hex_col_cursor, 0);

        // Blocks view sync must match block containing offset 16.
        ui_state.right_pane = RightPane::Blocks;
        sync_views_before_render(&app_state, &mut ui_state);
        let selected = ui_state
            .blocks_list_state
            .selected()
            .expect("Blocks view selection must be set");
        let items = ui_state
            .cached_blocks_items
            .as_ref()
            .expect("cached_blocks_items populated");
        assert_eq!(
            items[selected],
            BlockItem::Block {
                start: Addr(0x0334),
                end: Addr(0x033B),
                file_start: 16,
                file_end: 23,
                type_: BlockType::Code,
                collapsed: false,
            }
        );
    }

    #[test]
    fn test_vim_search_inline_editing_recall_and_empty_backspace_exit() {
        let mut core = Core::new();
        let mut ui_state = UIState::new(Theme::default());
        ui_state.last_search_query = "irq handler".to_string();
        ui_state.vim_search_active = true;
        ui_state.vim_search_input.clear();

        // Up on empty input recalls last_search_query.
        process_key_event(
            &mut core,
            &mut ui_state,
            KeyEvent::new(KeyCode::Up, KeyModifiers::NONE),
        );
        assert_eq!(ui_state.vim_search_input, "irq handler");

        // Ctrl+W deletes the last word ("handler").
        process_key_event(
            &mut core,
            &mut ui_state,
            KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL),
        );
        assert_eq!(ui_state.vim_search_input, "irq ");

        // Ctrl+U clears the entire input.
        process_key_event(
            &mut core,
            &mut ui_state,
            KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL),
        );
        assert!(ui_state.vim_search_input.is_empty());
        assert!(ui_state.vim_search_active);

        // Backspace on empty input exits inline Vim search cleanly.
        process_key_event(
            &mut core,
            &mut ui_state,
            KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE),
        );
        assert!(!ui_state.vim_search_active);
        assert_eq!(ui_state.status_bar.message, "Ready");
    }

    #[test]
    fn test_format_window_title_tracks_project_binary_and_dirty_flag() {
        let mut state = AppState::new();
        assert_eq!(
            format_window_title(&state),
            "Regenerator 2000",
            "empty state must show application name only"
        );

        state.file_path = Some(PathBuf::from("/tmp/demo.prg"));
        assert_eq!(
            format_window_title(&state),
            "Regenerator 2000 — demo.prg",
            "clean loaded binary must show its filename without dirty marker"
        );

        state.settings.description = "dirty edit".to_string();
        assert_eq!(
            format_window_title(&state),
            "Regenerator 2000 — demo.prg*",
            "unsaved settings edit must append '*' to the window title"
        );

        state.project_path = Some(PathBuf::from("/tmp/demo.regen2000proj"));
        state.mark_clean();
        assert_eq!(
            format_window_title(&state),
            "Regenerator 2000 — demo.regen2000proj",
            "project_path must take precedence over file_path once saved"
        );

        state.project_path = None;
        state.file_path = Some(PathBuf::from("/tmp/foo\x1b]2;evil\x07.prg"));
        let sanitized = format_window_title(&state);
        assert_eq!(sanitized, "Regenerator 2000 — foo]2;evil.prg");
        assert!(
            !sanitized.chars().any(char::is_control),
            "window title must strip all control characters: {sanitized:?}"
        );

        state.file_path = Some(PathBuf::from("/tmp/\x1b\x07"));
        assert_eq!(
            format_window_title(&state),
            "Regenerator 2000",
            "all-control filename must fall back to default title"
        );
    }

    #[test]
    fn stale_unpack_generation_is_ignored() {
        let mut core = Core::new();
        core.state
            .load_binary(Addr(0x1000), vec![0xEA, 0xEA])
            .expect("load active binary");
        let original_raw = core.state.raw_data.clone();
        let mut ui_state = UIState::new(Theme::default());
        let stale_gen = ui_state.unpack_generation;
        ui_state.bump_unpack_generation();

        handle_unpack_complete(
            stale_gen,
            Ok(sample_unpack_result()),
            &mut core,
            &mut ui_state,
        );

        assert_eq!(core.state.raw_data, original_raw);
        assert!(
            ui_state.active_dialog.is_none(),
            "stale unpack must not push ImportContextDialog"
        );
    }

    #[test]
    fn matching_unpack_generation_on_dirty_document_discards_without_overwriting() {
        let mut core = Core::new();
        core.state
            .load_binary(Addr(0x1000), vec![0xEA, 0xEA])
            .expect("load active binary");
        core.state.settings.description = "unsaved user edit".to_string();
        assert!(core.state.is_dirty());
        let original_raw = core.state.raw_data.clone();

        let mut ui_state = UIState::new(Theme::default());
        ui_state.pending_unpack_entry_mode = Some(EntryAnalysisMode::SkipEntryAnalysis);
        let current_gen = ui_state.unpack_generation;

        handle_unpack_complete(
            current_gen,
            Ok(sample_unpack_result()),
            &mut core,
            &mut ui_state,
        );

        assert_eq!(core.state.raw_data, original_raw);
        assert!(ui_state.pending_unpack_entry_mode.is_none());
        assert!(ui_state.active_dialog.is_none());
        assert_eq!(
            ui_state.status_message.as_deref(),
            Some("Unpack discarded: active document has unsaved edits")
        );
    }

    #[test]
    fn matching_unpack_generation_on_clean_document_applies_result() {
        let mut core = Core::new();
        core.state
            .load_binary(Addr(0x1000), vec![0xEA, 0xEA])
            .expect("load active binary");
        core.state.mark_clean();
        assert!(!core.state.is_dirty());

        let mut ui_state = UIState::new(Theme::default());
        let current_gen = ui_state.unpack_generation;
        let unpack_result = sample_unpack_result();
        let expected_mem = unpack_result.data.clone();

        handle_unpack_complete(current_gen, Ok(unpack_result), &mut core, &mut ui_state);

        assert_eq!(core.state.raw_data, expected_mem);
        assert!(
            ui_state.active_dialog.is_some(),
            "matching unpack on clean document must push ImportContextDialog"
        );
    }

    #[test]
    fn confirmed_dirty_unpack_applies_when_no_further_edits_occur_and_discards_on_new_edit() {
        // Case 1: Dirty document authorized at UnpackStarted -> applies when complete.
        let mut core = Core::new();
        core.state
            .load_binary(Addr(0x1000), vec![0xEA, 0xEA])
            .expect("load active binary");
        core.state.settings.description = "pre-unpack dirty edit".to_string();
        assert!(core.state.is_dirty());

        let mut ui_state = UIState::new(Theme::default());
        let gen1 = ui_state.bump_unpack_generation();
        ui_state.authorize_unpack_for_state(gen1, &core.state);
        let unpack_result = sample_unpack_result();
        let expected_mem = unpack_result.data.clone();

        handle_unpack_complete(gen1, Ok(unpack_result), &mut core, &mut ui_state);
        assert_eq!(core.state.raw_data, expected_mem);
        assert!(
            ui_state.active_dialog.is_some(),
            "confirmed dirty unpack without subsequent edits must apply"
        );

        // Case 2: Additional edit made while unpack runs -> discarded.
        let mut core2 = Core::new();
        core2
            .state
            .load_binary(Addr(0x1000), vec![0xEA, 0xEA])
            .expect("load active binary");
        core2.state.settings.description = "pre-unpack edit".to_string();
        let original_raw = core2.state.raw_data.clone();

        let mut ui_state2 = UIState::new(Theme::default());
        let gen2 = ui_state2.bump_unpack_generation();
        ui_state2.authorize_unpack_for_state(gen2, &core2.state);
        // Simulate another edit occurring while background unpack is in flight.
        core2.state.settings.description = "newer edit during unpack".to_string();

        handle_unpack_complete(gen2, Ok(sample_unpack_result()), &mut core2, &mut ui_state2);
        assert_eq!(core2.state.raw_data, original_raw);
        assert_eq!(
            ui_state2.status_message.as_deref(),
            Some("Unpack discarded: active document has unsaved edits")
        );
    }

    #[test]
    fn open_menu_blocks_background_mouse_scroll_move_and_right_click() {
        let mut core = Core::new();
        core.state
            .load_binary(Addr(0x1000), vec![0xEA; 64])
            .expect("load fixture");
        core.state.disassemble();

        let mut ui_state = UIState::new(Theme::default());
        ui_state.dismiss_logo = true;
        ui_state.menu_area = Rect::new(0, 0, 80, 1);
        ui_state.disassembly_area = Rect::new(0, 1, 40, 22);
        ui_state.right_pane_area = Rect::new(40, 1, 40, 22);
        ui_state.status_bar_area = Rect::new(0, 23, 80, 1);
        ui_state.right_pane = RightPane::HexDump16;
        ui_state.active_pane = ActivePane::Disassembly;
        ui_state.cursor_index = 0;

        ui_state.menu.active = true;
        ui_state.menu.selected_category = 1; // Edit menu
        ui_state.menu.select_first_enabled_item();

        let (tx, _rx) = mpsc::channel();
        for kind in [
            MouseEventKind::Moved,
            MouseEventKind::Down(MouseButton::Right),
            MouseEventKind::ScrollDown,
        ] {
            let mut should_render = false;
            handle_mouse_event(
                MouseEvent {
                    kind,
                    column: 60, // over right_pane_area (outside popup)
                    row: 10,
                    modifiers: KeyModifiers::NONE,
                },
                &mut core,
                &mut ui_state,
                &tx,
                &mut should_render,
            );
            assert_eq!(
                ui_state.active_pane,
                ActivePane::Disassembly,
                "open menu must not switch active_pane on {kind:?}"
            );
            assert!(
                ui_state.menu.active,
                "non-left mouse event {kind:?} should keep menu open"
            );
            assert!(
                !should_render,
                "swallowed {kind:?} outside popup should not force a redraw"
            );
        }
    }
}
