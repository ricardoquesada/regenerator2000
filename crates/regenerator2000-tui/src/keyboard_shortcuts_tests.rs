//! Comprehensive 3-Pillar Keyboard Shortcut Verification Suite.
//!
//! This module tests the full TUI key-routing pipeline through [`process_key_event`] without
//! coupling assertions to terminal pixel or cell coordinates.
//!
//! # Architecture of the 3 Pillars
//!
//! - **Pillar 1 (`test_global_shortcuts_across_all_panes`)**: Iterates over all 7 [`ActivePane`]
//!   variants. Verifies that every global shortcut produces its expected effect and view-local
//!   bindings never hijack global shortcuts.
//! - **Pillar 2 (`test_navigable_shortcuts_all_views`, `test_*_view_shortcuts`, `test_menu_and_dialog_navigation`)**:
//!   Exercises view-local, [`Navigable`], selection, scope-nudging, and dialog shortcuts through
//!   [`process_key_event`]. Tests both shifted and unshifted key modifier variants.
//! - **Pillar 3 (`test_shortcut_layers_synchronization`)**: Verifies 4-layer metadata parity across
//!   live input dispatch, [`MenuState::new`], [`ShortcutsDialog::shortcuts`], and
//!   `docs/keyboard_shortcuts.md`.

use crate::commands::UndoStack;
use crate::events::process_key_event;
use crate::state::actions::AppAction;
use crate::state::types::{BlockType, HexdumpViewMode, ImmediateFormat};
use crate::state::{
    Addr, Assembler, BlockItem, EnumDefinition, Label, LabelKind, LabelType, Location, OffsetRadix,
    RegionId, RegionKind, SymbolicOffset, SymbolicOffsetBase,
};
use crate::theme::Theme;
use crate::ui;
use crate::ui::dialog_keyboard_shortcut::{ShortcutEntry, ShortcutsDialog};
use crate::ui::menu::{self, MenuState, SearchHistory};
use crate::ui::navigable::Navigable;
use crate::ui::view_blocks::BlocksView;
use crate::ui_state::{ActivePane, RightPane, ScreenRamMode, UIState};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyEventState, KeyModifiers};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Cell;
use regenerator2000_core::Core;
use regenerator2000_core::disassembler::DisassemblyLineKind;
use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::Path;
use std::sync::mpsc;

fn load_workspace_doc(filename: &str) -> Option<String> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs")
        .join(filename);
    if !path.is_file() {
        return None;
    }
    Some(fs::read_to_string(&path).expect("workspace docs markdown file should be readable"))
}

const ALL_PANES: [ActivePane; 7] = [
    ActivePane::Disassembly,
    ActivePane::HexDump,
    ActivePane::Sprites,
    ActivePane::Charset,
    ActivePane::Bitmap,
    ActivePane::Blocks,
    ActivePane::Debugger,
];

/// Constructs a press [`KeyEvent`] for the given key code and modifiers.
fn key(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
    KeyEvent::new(code, modifiers)
}

/// Sends a single key press through the full TUI key-routing pipeline.
fn send_key(core: &mut Core, ui_state: &mut UIState, code: KeyCode, modifiers: KeyModifiers) {
    process_key_event(core, ui_state, key(code, modifiers));
}

/// Deterministic headless test harness wrapping [`Core`] and [`UIState`].
struct ShortcutTestHarness {
    core: Core,
    ui_state: UIState,
}

impl ShortcutTestHarness {
    /// Builds a deterministic in-memory [`Core`] + [`UIState`] with 8,192 bytes of C64 data
    /// loaded at `Addr(0x0800)`.
    fn new() -> Self {
        let mut core = Core::new();
        let mut ui_state = UIState::new(Theme::from_name("Solarized Dark"));
        ui_state.file_dialog_current_dir = env::temp_dir();

        // Populate 8,192 bytes of deterministic C64 code and graphics data at $0800..$2800.
        let mut data = vec![0u8; 8192];
        for (i, byte) in data.iter_mut().enumerate() {
            *byte = ((i * 37 + 13) & 0xFF) as u8;
        }

        // $0800..$0840: 6502 code region
        data[0..64].fill(0xEA); // Fill with NOPs by default
        // $0800: LDA #$42 (immediate mode instruction)
        data[0] = 0xA9;
        data[1] = 0x42;
        // $0802: LDX #$10 (consecutive immediate mode instruction for [ / ] packing)
        data[2] = 0xA2;
        data[3] = 0x10;
        // $0804: JSR $0810 (subroutine call for Enter JumpToOperand and Ctrl+x FindReferences)
        data[4] = 0x20;
        data[5] = 0x10;
        data[6] = 0x08;
        // $0807: JSR $0820 (jump target for Enter and Backspace, and lets flow analysis reach $080A)
        data[7] = 0x20;
        data[8] = 0x20;
        data[9] = 0x08;
        // $080A: JSR $FFD2 (external Kernal call generating an external label line at top)
        data[10] = 0x20;
        data[11] = 0xD2;
        data[12] = 0xFF;
        // $080D: NOP, $080E: NOP, $080F: RTS
        data[13] = 0xEA;
        data[14] = 0xEA;
        data[15] = 0x60;
        // $0810: LDA #$99, $0812: NOP, $0813: RTS (subroutine target + scope auto-end)
        data[16] = 0xA9;
        data[17] = 0x99;
        data[18] = 0xEA;
        data[19] = 0x60;
        // $0820: LDA #$77, $0822: RTS (jump target)
        data[32] = 0xA9;
        data[33] = 0x77;
        data[34] = 0x60;

        // $0880..$0883: Valid 6502 instructions inside DataByte block for 'd' (DisassembleAddress)
        data[128] = 0xA9;
        data[129] = 0x55;
        data[130] = 0x60;

        core.state
            .load_binary(Addr(0x0800), data)
            .expect("load_binary must succeed");

        // Configure distinct blocks for blocks view & unexplored block navigation:
        // 0..64 ($0800..$0840): Code
        // 64..128 ($0840..$0880): Undefined (unexplored #1)
        // 128..192 ($0880..$08C0): DataByte
        // 192..256 ($08C0..$0900): Undefined (unexplored #2)
        // 256..8192 ($0900..$2800): DataByte
        core.state.block_types[0..64].fill(BlockType::Code);
        core.state.block_types[64..128].fill(BlockType::Undefined);
        core.state.block_types[128..192].fill(BlockType::DataByte);
        core.state.block_types[192..256].fill(BlockType::Undefined);
        core.state.block_types[256..8192].fill(BlockType::DataByte);
        core.state.disassemble();

        // Start with a clean undo stack so !core.state.is_dirty().
        core.state.undo_stack = UndoStack::new();
        core.state.mark_clean();

        let origin_idx = core.state.line_index_for_address(Addr(0x0800)).unwrap_or(0);
        ui_state.cursor_index = origin_idx;
        ui_state.scroll_index = origin_idx;
        ui_state.blocks_list_state.select(Some(0));
        ui_state.sync_tui_to_core();
        core.view = ui_state.core.clone();

        Self { core, ui_state }
    }

    /// Sends a single key press through [`process_key_event`].
    fn press(&mut self, code: KeyCode, modifiers: KeyModifiers) {
        send_key(&mut self.core, &mut self.ui_state, code, modifiers);
    }

    /// Switches focus to `pane` and ensures the corresponding [`RightPane`] is visible.
    fn set_pane(&mut self, pane: ActivePane) {
        self.ui_state.active_pane = pane;
        match pane {
            ActivePane::Disassembly => {}
            ActivePane::HexDump => {
                if !matches!(
                    self.ui_state.right_pane,
                    RightPane::HexDump16 | RightPane::HexDump8
                ) {
                    self.ui_state.right_pane = RightPane::HexDump16;
                }
            }
            ActivePane::Sprites => {
                if !matches!(
                    self.ui_state.right_pane,
                    RightPane::Sprites2Col | RightPane::Sprites1Col
                ) {
                    self.ui_state.right_pane = RightPane::Sprites2Col;
                }
            }
            ActivePane::Charset => {
                if !matches!(
                    self.ui_state.right_pane,
                    RightPane::Charset8Col | RightPane::Charset4Col
                ) {
                    self.ui_state.right_pane = RightPane::Charset8Col;
                }
            }
            ActivePane::Bitmap => {
                self.ui_state.right_pane = RightPane::Bitmap;
            }
            ActivePane::Blocks => {
                self.ui_state.right_pane = RightPane::Blocks;
                if self.ui_state.blocks_list_state.selected().is_none() {
                    self.ui_state.blocks_list_state.select(Some(0));
                }
            }
            ActivePane::Debugger => {
                self.ui_state.right_pane = RightPane::Debugger;
            }
        }
        self.ui_state.sync_tui_to_core();
        self.core.view = self.ui_state.core.clone();
    }

    /// Renders the currently active modal dialog into a headless buffer and returns its top border line.
    fn active_dialog_title(&mut self) -> Option<String> {
        let dialog = self.ui_state.active_dialog.take()?;
        let backend = TestBackend::new(120, 40);
        let mut terminal = Terminal::new(backend).expect("TestBackend terminal must initialize");
        terminal
            .draw(|f| {
                let area = f.area();
                dialog.render(f, area, &self.core.state, &mut self.ui_state);
            })
            .expect("dialog render must succeed");
        self.ui_state.active_dialog = Some(dialog);

        let area = self.ui_state.active_dialog_area;
        let buf = terminal.backend().buffer();
        let mut top_line = String::new();
        for x in area.x..area.right() {
            top_line.push_str(buf[(x, area.y)].symbol());
        }
        Some(top_line)
    }

    /// Closes any active dialog, clears the dialog queue, closes the menu bar, and resets quit/dirty flags.
    fn dismiss_dialog(&mut self) {
        self.ui_state.active_dialog = None;
        self.ui_state.dialog_queue.clear();
        self.ui_state.menu.active = false;
        self.ui_state.menu.selected_item = None;
        self.ui_state.vim_search_active = false;
        self.ui_state.vim_search_input.clear();
        self.ui_state.input_buffer.clear();
        self.ui_state.should_quit = false;
        self.core.state.mark_clean();
    }

    /// Finds the disassembly line index for `addr` (selecting the content line with non-empty bytes
    /// when multiple lines share an address).
    fn line_index_for_addr(&self, addr: Addr) -> usize {
        self.core
            .state
            .disassembly
            .iter()
            .position(|l| l.address == addr && (!l.bytes.is_empty() || l.is_collapsed))
            .or_else(|| self.core.state.line_index_for_address(addr))
            .expect("address must exist in disassembly")
    }
}

/// Checks that `handle_key_event` ignores `KeyEventKind::Release` and `KeyEventKind::Repeat`.
#[test]
fn test_key_release_and_repeat_ignored() {
    let mut h = ShortcutTestHarness::new();
    let initial_cursor = h.ui_state.cursor_index;

    let release_event = KeyEvent {
        code: KeyCode::Down,
        modifiers: KeyModifiers::NONE,
        kind: KeyEventKind::Release,
        state: KeyEventState::NONE,
    };
    process_key_event(&mut h.core, &mut h.ui_state, release_event);
    assert_eq!(h.ui_state.cursor_index, initial_cursor);

    let repeat_event = KeyEvent {
        code: KeyCode::Down,
        modifiers: KeyModifiers::NONE,
        kind: KeyEventKind::Repeat,
        state: KeyEventState::NONE,
    };
    process_key_event(&mut h.core, &mut h.ui_state, repeat_event);
    assert_eq!(h.ui_state.cursor_index, initial_cursor);
}

// =============================================================================
// PILLAR 1: Global Shortcut Non-Shadowing Matrix Across All 7 ActivePanes
// =============================================================================

/// Pillar 1 Matrix Test: Iterates over all 7 [`ActivePane`] variants and checks every global
/// shortcut. Ensures view-local handlers never hijack menu, file, undo/redo, debugger, or pane
/// switching shortcuts.
#[test]
fn test_global_shortcuts_across_all_panes() {
    let mut h = ShortcutTestHarness::new();

    for pane in ALL_PANES {
        h.dismiss_dialog();
        h.set_pane(pane);
        let origin_idx = h.line_index_for_addr(Addr(0x0800));
        h.ui_state.cursor_index = origin_idx;
        h.ui_state.sync_tui_to_core();
        h.core.view = h.ui_state.core.clone();

        // 1. Main Menu Activation: F10
        h.press(KeyCode::F(10), KeyModifiers::NONE);
        assert!(
            h.ui_state.menu.active,
            "F10 failed to activate menu in pane {pane:?}"
        );
        h.dismiss_dialog();

        // 2. Menu Category Hotkeys: Alt+f, Alt+t, Alt+j, Alt+r, Alt+v, Alt+u, Alt+h
        let menu_hotkeys = [
            ('f', 0, "File"),
            ('t', 1, "Edit"),
            ('j', 2, "Jump"),
            ('r', 3, "Search"),
            ('v', 4, "View"),
            ('u', 5, "Debugger"),
            ('h', 6, "Help"),
        ];
        for (ch, expected_cat, cat_name) in menu_hotkeys {
            h.set_pane(pane);
            let cursor_before = h.ui_state.cursor_index;
            let hex_col_before = h.ui_state.hex_col_cursor;
            h.press(KeyCode::Char(ch), KeyModifiers::ALT);
            assert!(
                h.ui_state.menu.active,
                "Alt+{ch} ({cat_name}) did not activate menu in pane {pane:?}"
            );
            assert_eq!(
                h.ui_state.menu.selected_category, expected_cat,
                "Alt+{ch} selected wrong category in pane {pane:?}"
            );
            assert!(
                h.ui_state.menu.selected_item.is_some(),
                "Alt+{ch} did not select an enabled menu item in pane {pane:?}"
            );
            assert_eq!(
                h.ui_state.cursor_index, cursor_before,
                "Alt+{ch} mutated disassembly cursor in pane {pane:?}"
            );
            assert_eq!(
                h.ui_state.hex_col_cursor, hex_col_before,
                "Alt+{ch} mutated hex column cursor in pane {pane:?}"
            );
            h.dismiss_dialog();
        }

        // 3. Quit Application: Ctrl+q (clean vs. dirty state)
        h.set_pane(pane);
        h.press(KeyCode::Char('q'), KeyModifiers::CONTROL);
        assert!(
            h.ui_state.should_quit,
            "Ctrl+q did not set should_quit in clean state for pane {pane:?}"
        );
        h.dismiss_dialog();

        // Dirty state: Ctrl+q must open Unsaved Changes ConfirmationDialog
        h.core.state.last_saved_pointer = usize::MAX;
        assert!(h.core.state.is_dirty());
        h.press(KeyCode::Char('q'), KeyModifiers::CONTROL);
        assert!(
            !h.ui_state.should_quit,
            "Ctrl+q should not quit immediately when dirty in pane {pane:?}"
        );
        let title = h
            .active_dialog_title()
            .expect("Ctrl+q when dirty must open ConfirmationDialog");
        assert!(
            title.contains("Unsaved Changes"),
            "Expected Unsaved Changes dialog on dirty Ctrl+q in {pane:?}, got {title}"
        );
        h.dismiss_dialog();

        // 4. Open File: Ctrl+o
        h.set_pane(pane);
        h.press(KeyCode::Char('o'), KeyModifiers::CONTROL);
        let title = h
            .active_dialog_title()
            .expect("Ctrl+o must open OpenDialog");
        assert!(
            title.contains("Open File"),
            "Ctrl+o opened wrong dialog in {pane:?}: {title}"
        );
        h.dismiss_dialog();

        // 5. Open Recent Projects: Alt+o, Ctrl+Shift+o, Ctrl+Shift+O
        for (code, mods) in [
            (KeyCode::Char('o'), KeyModifiers::ALT),
            (
                KeyCode::Char('o'),
                KeyModifiers::CONTROL | KeyModifiers::SHIFT,
            ),
            (
                KeyCode::Char('O'),
                KeyModifiers::CONTROL | KeyModifiers::SHIFT,
            ),
        ] {
            h.set_pane(pane);
            h.press(code, mods);
            let title = h
                .active_dialog_title()
                .expect("OpenRecent shortcut must open OpenRecentDialog");
            assert!(
                title.contains("Open Recent"),
                "OpenRecent ({code:?}, {mods:?}) opened wrong dialog in {pane:?}: {title}"
            );
            h.dismiss_dialog();
        }

        // 6. Save Project (Ctrl+s) & Save Project As (Alt+s, Ctrl+Shift+s, Ctrl+Shift+S)
        // Critical regression guard: must NEVER mutate BitmapView's bitmap_screen_ram_mode!
        let initial_screen_ram = ScreenRamMode::AfterBitmap;
        h.ui_state.bitmap_screen_ram_mode = initial_screen_ram;
        h.set_pane(pane);
        h.press(KeyCode::Char('s'), KeyModifiers::CONTROL);
        assert_eq!(
            h.ui_state.bitmap_screen_ram_mode, initial_screen_ram,
            "Ctrl+s shadowed by BitmapView in pane {pane:?}"
        );
        let title = h
            .active_dialog_title()
            .expect("Ctrl+s must open SaveAsDialog when project_path is None");
        assert!(
            title.contains("Save"),
            "Ctrl+s opened wrong dialog in {pane:?}: {title}"
        );
        h.dismiss_dialog();

        for (code, mods) in [
            (KeyCode::Char('s'), KeyModifiers::ALT),
            (
                KeyCode::Char('s'),
                KeyModifiers::CONTROL | KeyModifiers::SHIFT,
            ),
            (
                KeyCode::Char('S'),
                KeyModifiers::CONTROL | KeyModifiers::SHIFT,
            ),
        ] {
            h.ui_state.bitmap_screen_ram_mode = initial_screen_ram;
            h.set_pane(pane);
            h.press(code, mods);
            assert_eq!(
                h.ui_state.bitmap_screen_ram_mode, initial_screen_ram,
                "SaveAs ({code:?}, {mods:?}) mutated bitmap_screen_ram_mode in pane {pane:?}"
            );
            let title = h
                .active_dialog_title()
                .expect("SaveAs shortcut must open SaveAsDialog");
            assert!(
                title.contains("Save"),
                "SaveAs ({code:?}, {mods:?}) opened wrong dialog in {pane:?}: {title}"
            );
            h.dismiss_dialog();
        }

        // 7. Export to .asm (Ctrl+e) & Export to .asm as... (Alt+e, Ctrl+Shift+e, Ctrl+Shift+E)
        h.set_pane(pane);
        let block_type_before = h.core.state.block_types[0];
        h.press(KeyCode::Char('e'), KeyModifiers::CONTROL);
        let title = h
            .active_dialog_title()
            .expect("Ctrl+e must open ExportAsDialog");
        assert!(
            title.contains("Export"),
            "Ctrl+e opened wrong dialog in {pane:?}: {title}"
        );
        h.dismiss_dialog();

        for (code, mods) in [
            (KeyCode::Char('e'), KeyModifiers::ALT),
            (
                KeyCode::Char('e'),
                KeyModifiers::CONTROL | KeyModifiers::SHIFT,
            ),
            (
                KeyCode::Char('E'),
                KeyModifiers::CONTROL | KeyModifiers::SHIFT,
            ),
        ] {
            h.set_pane(pane);
            h.press(code, mods);
            assert_eq!(
                h.core.state.block_types[0], block_type_before,
                "ExportAsmAs ({code:?}, {mods:?}) must not set ExternalFile block in {pane:?}"
            );
            let title = h
                .active_dialog_title()
                .expect("ExportAsmAs shortcut must open ExportAsDialog");
            assert!(
                title.contains("Export"),
                "ExportAsmAs ({code:?}, {mods:?}) opened wrong dialog in {pane:?}: {title}"
            );
            h.dismiss_dialog();
        }

        // 8. Document Settings (Alt+d, Ctrl+Shift+d, Ctrl+Shift+D)
        for (code, mods) in [
            (KeyCode::Char('d'), KeyModifiers::ALT),
            (
                KeyCode::Char('d'),
                KeyModifiers::CONTROL | KeyModifiers::SHIFT,
            ),
            (
                KeyCode::Char('D'),
                KeyModifiers::CONTROL | KeyModifiers::SHIFT,
            ),
        ] {
            h.set_pane(pane);
            let cursor_before = h.ui_state.cursor_index;
            h.press(code, mods);
            assert_eq!(
                h.ui_state.cursor_index, cursor_before,
                "DocumentSettings ({code:?}, {mods:?}) was swallowed by Ctrl+d PageDown in {pane:?}"
            );
            let title = h
                .active_dialog_title()
                .expect("DocumentSettings shortcut must open DocumentSettingsDialog");
            assert!(
                title.contains("Document Settings"),
                "DocumentSettings opened wrong dialog in {pane:?}: {title}"
            );
            h.dismiss_dialog();
        }

        // 9. System Settings (Alt+p, Ctrl+,)
        for (code, mods) in [
            (KeyCode::Char('p'), KeyModifiers::ALT),
            (KeyCode::Char(','), KeyModifiers::CONTROL),
        ] {
            h.set_pane(pane);
            h.press(code, mods);
            let title = h
                .active_dialog_title()
                .expect("Settings shortcut must open SettingsDialog");
            assert!(
                title.contains("Settings"),
                "Settings ({code:?}, {mods:?}) opened wrong dialog in {pane:?}: {title}"
            );
            h.dismiss_dialog();
        }

        // 10. Global Undo (u) and Redo (Ctrl+r)
        // First apply a reversible action in Disassembly (convert $0800 to DataByte), then Undo/Redo from `pane`.
        h.set_pane(ActivePane::Disassembly);
        h.ui_state.cursor_index = h.line_index_for_addr(Addr(0x0800));
        h.press(KeyCode::Char('b'), KeyModifiers::NONE);
        assert_eq!(h.core.state.block_types[0], BlockType::DataByte);

        h.set_pane(pane);
        h.press(KeyCode::Char('u'), KeyModifiers::NONE);
        assert_eq!(
            h.core.state.block_types[0],
            BlockType::Code,
            "Global 'u' (Undo) failed in pane {pane:?}"
        );
        h.press(KeyCode::Char('r'), KeyModifiers::CONTROL);
        assert_eq!(
            h.core.state.block_types[0],
            BlockType::DataByte,
            "Global Ctrl+r (Redo) failed in pane {pane:?}"
        );
        // Undo once more to restore Code at $0800
        h.press(KeyCode::Char('u'), KeyModifiers::NONE);
        assert_eq!(h.core.state.block_types[0], BlockType::Code);
        h.dismiss_dialog();

        // 11. Auto-Analyze: Ctrl+a
        h.set_pane(pane);
        h.press(KeyCode::Char('a'), KeyModifiers::CONTROL);
        assert_eq!(
            h.core.state.block_types[0],
            BlockType::Code,
            "Ctrl+a (Analyze) failed in pane {pane:?}"
        );
        // Restore our synthetic Undefined/DataByte test layout after Ctrl+a
        h.core.state.undo_last_command();
        h.dismiss_dialog();

        // 12. Toggle Bookmark (Ctrl+b) & List Bookmarks (Alt+b, Alt+Shift+b/B, Ctrl+Shift+b/B)
        // Critical regression guard: in BitmapView, Ctrl+b and Alt+b previously converted 8,000 bytes to DataByte!
        let origin_idx = h.line_index_for_addr(Addr(0x0800));
        h.ui_state.cursor_index = origin_idx;
        h.set_pane(pane);
        let block_types_snapshot = h.core.state.block_types.clone();
        let undo_ptr_before = h.core.state.undo_stack.pointer();

        h.press(KeyCode::Char('b'), KeyModifiers::CONTROL);
        assert_eq!(
            h.core.state.undo_stack.pointer(),
            undo_ptr_before + 1,
            "Ctrl+b failed to push SetBookmark command in pane {pane:?}"
        );
        assert_eq!(
            h.core.state.block_types, block_types_snapshot,
            "Ctrl+b destructively mutated block_types in pane {pane:?}!"
        );

        // Seed a named bookmark at $0800 and verify Ctrl+b toggles it off cleanly
        h.core.state.annotations.update(Location::Offset(0), |e| {
            e.bookmark = Some("Entry".to_string());
        });
        assert!(
            h.core
                .state
                .annotations
                .get(Location::Offset(0))
                .and_then(|e| e.bookmark.as_ref())
                .is_some()
        );
        h.press(KeyCode::Char('b'), KeyModifiers::CONTROL);
        assert!(
            h.core
                .state
                .annotations
                .get(Location::Offset(0))
                .and_then(|e| e.bookmark.as_ref())
                .is_none(),
            "Ctrl+b failed to remove bookmark at $0800 in pane {pane:?}"
        );
        h.dismiss_dialog();

        for (code, mods) in [
            (KeyCode::Char('b'), KeyModifiers::ALT),
            (KeyCode::Char('b'), KeyModifiers::ALT | KeyModifiers::SHIFT),
            (KeyCode::Char('B'), KeyModifiers::ALT | KeyModifiers::SHIFT),
            (
                KeyCode::Char('b'),
                KeyModifiers::CONTROL | KeyModifiers::SHIFT,
            ),
            (
                KeyCode::Char('B'),
                KeyModifiers::CONTROL | KeyModifiers::SHIFT,
            ),
        ] {
            h.set_pane(pane);
            h.press(code, mods);
            assert_eq!(
                h.core.state.block_types, block_types_snapshot,
                "ListBookmarks ({code:?}, {mods:?}) destructively mutated block_types in pane {pane:?}!"
            );
            let title = h
                .active_dialog_title()
                .expect("ListBookmarks shortcut must open BookmarksDialog");
            assert!(
                title.contains("Bookmarks"),
                "ListBookmarks ({code:?}, {mods:?}) opened wrong dialog in {pane:?}: {title}"
            );
            h.dismiss_dialog();
        }

        // 13. Jump to Address (Alt+g, Ctrl+g) & Jump to Line (Alt+Shift+g/G, Ctrl+Shift+g/G)
        for (code, mods) in [
            (KeyCode::Char('g'), KeyModifiers::ALT),
            (KeyCode::Char('g'), KeyModifiers::CONTROL),
        ] {
            h.set_pane(pane);
            h.press(code, mods);
            let title = h
                .active_dialog_title()
                .expect("JumpToAddress shortcut must open JumpToAddressDialog");
            assert!(
                title.contains("Jump To Address"),
                "JumpToAddress ({code:?}, {mods:?}) opened wrong dialog in {pane:?}: {title}"
            );
            h.dismiss_dialog();
        }

        for (code, mods) in [
            (KeyCode::Char('g'), KeyModifiers::ALT | KeyModifiers::SHIFT),
            (KeyCode::Char('G'), KeyModifiers::ALT | KeyModifiers::SHIFT),
            (
                KeyCode::Char('g'),
                KeyModifiers::CONTROL | KeyModifiers::SHIFT,
            ),
            (
                KeyCode::Char('G'),
                KeyModifiers::CONTROL | KeyModifiers::SHIFT,
            ),
        ] {
            h.set_pane(pane);
            let cursor_before = h.ui_state.cursor_index;
            h.press(code, mods);
            assert_eq!(
                h.ui_state.cursor_index, cursor_before,
                "JumpToLine ({code:?}, {mods:?}) was swallowed by Shift+G in {pane:?}"
            );
            let title = h
                .active_dialog_title()
                .expect("JumpToLine shortcut must open JumpToLineDialog");
            assert!(
                title.contains("Jump To Line"),
                "JumpToLine ({code:?}, {mods:?}) opened wrong dialog in {pane:?}: {title}"
            );
            h.dismiss_dialog();
        }

        // 14. Go to Symbol (Ctrl+p)
        h.set_pane(pane);
        h.press(KeyCode::Char('p'), KeyModifiers::CONTROL);
        let title = h
            .active_dialog_title()
            .expect("Ctrl+p must open GoToSymbolDialog");
        assert!(
            title.contains("Go to Symbol"),
            "Ctrl+p opened wrong dialog in {pane:?}: {title}"
        );
        h.dismiss_dialog();

        // 15. Find References (Ctrl+x)
        // Critical regression guard: in BitmapView, Ctrl+x previously set ScreenRamMode::AfterBitmap!
        h.ui_state.bitmap_screen_ram_mode = ScreenRamMode::BankOffset(3);
        h.ui_state.cursor_index = h.line_index_for_addr(Addr(0x0810));
        h.set_pane(pane);
        h.press(KeyCode::Char('x'), KeyModifiers::CONTROL);
        assert_eq!(
            h.ui_state.bitmap_screen_ram_mode,
            ScreenRamMode::BankOffset(3),
            "Ctrl+x was hijacked by BitmapView 'x' in pane {pane:?}"
        );
        if pane == ActivePane::Disassembly {
            let title = h
                .active_dialog_title()
                .expect("Ctrl+x in Disassembly must open FindReferencesDialog");
            assert!(
                title.contains("References"),
                "Ctrl+x opened wrong dialog in Disassembly: {title}"
            );
        } else {
            assert!(
                h.ui_state.active_dialog.is_none(),
                "Ctrl+x outside Disassembly should not open a dialog in {pane:?}"
            );
            assert_eq!(
                h.ui_state.status_bar.message,
                "Action only available in Disassembly View"
            );
        }
        h.dismiss_dialog();

        // 16. Jump Next / Prev Unexplored Block (Ctrl+n, Alt+n, Ctrl+Shift+n/N, Alt+Shift+n/N)
        h.ui_state.cursor_index = h.line_index_for_addr(Addr(0x0800));
        h.set_pane(pane);
        h.press(KeyCode::Char('n'), KeyModifiers::CONTROL);
        assert_eq!(
            h.core.state.disassembly[h.ui_state.cursor_index].address,
            Addr(0x0840),
            "Ctrl+n did not jump to first unexplored block ($0840) in pane {pane:?}"
        );
        h.press(KeyCode::Char('n'), KeyModifiers::ALT);
        assert_eq!(
            h.core.state.disassembly[h.ui_state.cursor_index].address,
            Addr(0x08C0),
            "Alt+n did not jump to second unexplored block ($08C0) in pane {pane:?}"
        );
        h.press(
            KeyCode::Char('n'),
            KeyModifiers::CONTROL | KeyModifiers::SHIFT,
        );
        assert_eq!(
            h.core.state.disassembly[h.ui_state.cursor_index].address,
            Addr(0x0840),
            "Ctrl+Shift+n did not jump back to $0840 in pane {pane:?}"
        );
        // Move forward again and test uppercase 'N' with CONTROL | SHIFT
        h.press(KeyCode::Char('n'), KeyModifiers::CONTROL);
        assert_eq!(
            h.core.state.disassembly[h.ui_state.cursor_index].address,
            Addr(0x08C0)
        );
        h.press(
            KeyCode::Char('N'),
            KeyModifiers::CONTROL | KeyModifiers::SHIFT,
        );
        assert_eq!(
            h.core.state.disassembly[h.ui_state.cursor_index].address,
            Addr(0x0840),
            "Ctrl+Shift+N did not jump back to $0840 in pane {pane:?}"
        );
        // Test Alt+Shift+n and Alt+Shift+N terminal-safe fallbacks
        h.press(KeyCode::Char('n'), KeyModifiers::ALT);
        assert_eq!(
            h.core.state.disassembly[h.ui_state.cursor_index].address,
            Addr(0x08C0)
        );
        h.press(KeyCode::Char('n'), KeyModifiers::ALT | KeyModifiers::SHIFT);
        assert_eq!(
            h.core.state.disassembly[h.ui_state.cursor_index].address,
            Addr(0x0840),
            "Alt+Shift+n did not jump back to $0840 in pane {pane:?}"
        );
        h.press(KeyCode::Char('n'), KeyModifiers::ALT);
        assert_eq!(
            h.core.state.disassembly[h.ui_state.cursor_index].address,
            Addr(0x08C0)
        );
        h.press(KeyCode::Char('N'), KeyModifiers::ALT | KeyModifiers::SHIFT);
        assert_eq!(
            h.core.state.disassembly[h.ui_state.cursor_index].address,
            Addr(0x0840),
            "Alt+Shift+N did not jump back to $0840 in pane {pane:?}"
        );

        // 17. Escape / Cancel: clears input_buffer and visual mode
        h.set_pane(pane);
        h.ui_state.input_buffer = "42".to_string();
        h.ui_state.is_visual_mode = true;
        h.ui_state.selection_start = Some(0);
        h.press(KeyCode::Esc, KeyModifiers::NONE);
        assert!(
            !h.ui_state.is_visual_mode,
            "Esc did not clear is_visual_mode in pane {pane:?}"
        );

        // 18. VICE Debugger Function Keys: F2, Shift+F2, F4, F6, F7, F8, Shift+F8, F9
        h.set_pane(pane);
        h.press(KeyCode::F(2), KeyModifiers::SHIFT);
        let title = h
            .active_dialog_title()
            .expect("Shift+F2 must open BreakpointAddressDialog");
        assert!(
            title.contains("Breakpoint"),
            "Shift+F2 opened wrong dialog in {pane:?}: {title}"
        );
        h.dismiss_dialog();

        h.set_pane(pane);
        h.press(KeyCode::F(6), KeyModifiers::NONE);
        let title = h
            .active_dialog_title()
            .expect("F6 must open WatchpointAddressDialog");
        assert!(
            title.contains("Watchpoint"),
            "F6 opened wrong dialog in {pane:?}: {title}"
        );
        h.dismiss_dialog();

        for (f_key, mods) in [
            (KeyCode::F(2), KeyModifiers::NONE),
            (KeyCode::F(4), KeyModifiers::NONE),
            (KeyCode::F(7), KeyModifiers::NONE),
            (KeyCode::F(8), KeyModifiers::NONE),
            (KeyCode::F(8), KeyModifiers::SHIFT),
            (KeyCode::F(9), KeyModifiers::NONE),
        ] {
            h.set_pane(pane);
            h.press(f_key, mods);
            assert!(
                h.ui_state.active_dialog.is_none(),
                "{f_key:?} ({mods:?}) should not open a modal dialog in {pane:?}"
            );
        }

        // 18b. Menu availability for Symbolic Offset items across all 7 panes
        let search_history = if h.ui_state.last_search_query.is_empty() {
            SearchHistory::Empty
        } else {
            SearchHistory::HasQuery
        };
        h.ui_state.menu.update_availability(
            &h.core.state,
            h.ui_state.cursor_index,
            search_history,
            pane,
        );
        let edit_cat = h
            .ui_state
            .menu
            .categories
            .iter()
            .find(|c| c.name == "Edit")
            .expect("Edit category must exist");
        for item_name in [
            "Symbolic Offset...",
            "Increment Symbolic Offset",
            "Decrement Symbolic Offset",
        ] {
            let item = edit_cat
                .items
                .iter()
                .find(|i| i.name == item_name)
                .unwrap_or_else(|| panic!("Edit -> {item_name} must exist"));
            let expected_disabled = pane != ActivePane::Disassembly;
            assert_eq!(
                item.disabled, expected_disabled,
                "Menu item 'Edit -> {item_name}' disabled state mismatch in pane {pane:?}"
            );
        }
    }

    // 19. Right-Pane Toggling & Cycling (Alt+1..6, Ctrl+1..6) and Tab Cycling
    for mods in [KeyModifiers::ALT, KeyModifiers::CONTROL] {
        h.set_pane(ActivePane::Disassembly);
        h.ui_state.right_pane = RightPane::None;
        h.ui_state.input_buffer.clear();

        // 1: Blocks (Toggle On -> Off)
        h.press(KeyCode::Char('1'), mods);
        assert_eq!(h.ui_state.right_pane, RightPane::Blocks);
        assert_eq!(h.ui_state.active_pane, ActivePane::Blocks);
        assert!(h.ui_state.input_buffer.is_empty());
        h.press(KeyCode::Char('1'), mods);
        assert_eq!(h.ui_state.right_pane, RightPane::None);
        assert_eq!(h.ui_state.active_pane, ActivePane::Disassembly);

        // 2: HexDump (16 -> 8 -> Off)
        h.press(KeyCode::Char('2'), mods);
        assert_eq!(h.ui_state.right_pane, RightPane::HexDump16);
        assert_eq!(h.ui_state.active_pane, ActivePane::HexDump);
        h.press(KeyCode::Char('2'), mods);
        assert_eq!(h.ui_state.right_pane, RightPane::HexDump8);
        assert_eq!(h.ui_state.active_pane, ActivePane::HexDump);
        h.press(KeyCode::Char('2'), mods);
        assert_eq!(h.ui_state.right_pane, RightPane::None);
        assert_eq!(h.ui_state.active_pane, ActivePane::Disassembly);

        // 3: Sprites (2Col -> 1Col -> Off)
        h.press(KeyCode::Char('3'), mods);
        assert_eq!(h.ui_state.right_pane, RightPane::Sprites2Col);
        assert_eq!(h.ui_state.active_pane, ActivePane::Sprites);
        h.press(KeyCode::Char('3'), mods);
        assert_eq!(h.ui_state.right_pane, RightPane::Sprites1Col);
        assert_eq!(h.ui_state.active_pane, ActivePane::Sprites);
        h.press(KeyCode::Char('3'), mods);
        assert_eq!(h.ui_state.right_pane, RightPane::None);
        assert_eq!(h.ui_state.active_pane, ActivePane::Disassembly);

        // 4: Charset (8Col -> 4Col -> Off)
        h.press(KeyCode::Char('4'), mods);
        assert_eq!(h.ui_state.right_pane, RightPane::Charset8Col);
        assert_eq!(h.ui_state.active_pane, ActivePane::Charset);
        h.press(KeyCode::Char('4'), mods);
        assert_eq!(h.ui_state.right_pane, RightPane::Charset4Col);
        assert_eq!(h.ui_state.active_pane, ActivePane::Charset);
        h.press(KeyCode::Char('4'), mods);
        assert_eq!(h.ui_state.right_pane, RightPane::None);
        assert_eq!(h.ui_state.active_pane, ActivePane::Disassembly);

        // 5: Bitmap (Toggle On -> Off)
        h.press(KeyCode::Char('5'), mods);
        assert_eq!(h.ui_state.right_pane, RightPane::Bitmap);
        assert_eq!(h.ui_state.active_pane, ActivePane::Bitmap);
        h.press(KeyCode::Char('5'), mods);
        assert_eq!(h.ui_state.right_pane, RightPane::None);
        assert_eq!(h.ui_state.active_pane, ActivePane::Disassembly);

        // 6: Debugger (Toggle On -> Off)
        h.press(KeyCode::Char('6'), mods);
        assert_eq!(h.ui_state.right_pane, RightPane::Debugger);
        assert_eq!(h.ui_state.active_pane, ActivePane::Debugger);
        // Tab switches between Debugger and Disassembly
        h.press(KeyCode::Tab, KeyModifiers::NONE);
        assert_eq!(h.ui_state.active_pane, ActivePane::Disassembly);
        h.press(KeyCode::Tab, KeyModifiers::NONE);
        assert_eq!(h.ui_state.active_pane, ActivePane::Debugger);
        h.press(KeyCode::Char('6'), mods);
        assert_eq!(h.ui_state.right_pane, RightPane::None);
        assert_eq!(h.ui_state.active_pane, ActivePane::Disassembly);
    }
}

// =============================================================================
// PILLAR 2: Exhaustive View-Specific, Navigable & Modal Functional Suite
// =============================================================================

/// Pillar 2 (`Navigable`): Checks vertical movement, paging, `Home`, `End`, and `[count]G` across
/// all 6 [`Navigable`] views.
#[test]
fn test_navigable_shortcuts_all_views() {
    let mut h = ShortcutTestHarness::new();
    // Disable right-pane auto-sync during isolated Navigable cursor tests so moving in
    // non-disassembly views isn't overwritten when testing Disassembly vs. RightPane.
    h.core.state.system_config.sync_hex_dump = false;
    h.core.state.system_config.sync_sprites_view = false;
    h.core.state.system_config.sync_charset_view = false;
    h.core.state.system_config.sync_bitmap_view = false;
    h.core.state.system_config.sync_blocks_view = false;

    // 1. DisassemblyView
    h.set_pane(ActivePane::Disassembly);
    h.press(KeyCode::Home, KeyModifiers::NONE);
    assert_eq!(h.ui_state.cursor_index, 0);
    // Clamping at 0 on Up / k
    h.press(KeyCode::Up, KeyModifiers::NONE);
    assert_eq!(h.ui_state.cursor_index, 0);
    h.press(KeyCode::Char('k'), KeyModifiers::NONE);
    assert_eq!(h.ui_state.cursor_index, 0);

    h.press(KeyCode::Down, KeyModifiers::NONE);
    assert_eq!(h.ui_state.cursor_index, 1);
    h.press(KeyCode::Char('j'), KeyModifiers::NONE);
    assert_eq!(h.ui_state.cursor_index, 2);
    h.press(KeyCode::Up, KeyModifiers::NONE);
    assert_eq!(h.ui_state.cursor_index, 1);
    h.press(KeyCode::Char('k'), KeyModifiers::NONE);
    assert_eq!(h.ui_state.cursor_index, 0);

    h.press(KeyCode::PageDown, KeyModifiers::NONE);
    let after_pgdn = h.ui_state.cursor_index;
    assert!(after_pgdn > 0);
    h.press(KeyCode::PageUp, KeyModifiers::NONE);
    assert_eq!(h.ui_state.cursor_index, 0);

    h.press(KeyCode::Char('d'), KeyModifiers::CONTROL);
    assert_eq!(h.ui_state.cursor_index, after_pgdn);
    h.press(KeyCode::Char('u'), KeyModifiers::CONTROL);
    assert_eq!(h.ui_state.cursor_index, 0);

    let disasm_last = h.core.state.disassembly.len() - 1;
    h.press(KeyCode::End, KeyModifiers::NONE);
    assert_eq!(h.ui_state.cursor_index, disasm_last);
    // Clamping at end on Down / j
    h.press(KeyCode::Down, KeyModifiers::NONE);
    assert_eq!(h.ui_state.cursor_index, disasm_last);
    h.press(KeyCode::Home, KeyModifiers::NONE);
    assert_eq!(h.ui_state.cursor_index, 0);

    // G with SHIFT and NONE (empty input_buffer -> jump to end)
    h.press(KeyCode::Char('G'), KeyModifiers::SHIFT);
    assert_eq!(h.ui_state.cursor_index, disasm_last);
    h.press(KeyCode::Home, KeyModifiers::NONE);
    h.press(KeyCode::Char('G'), KeyModifiers::NONE);
    assert_eq!(h.ui_state.cursor_index, disasm_last);

    // [count]G in DisassemblyView jumps to 1-based visual line
    h.press(KeyCode::Char('3'), KeyModifiers::NONE);
    assert_eq!(h.ui_state.input_buffer, "3");
    h.press(KeyCode::Char('G'), KeyModifiers::SHIFT);
    assert!(h.ui_state.input_buffer.is_empty());
    assert_eq!(h.ui_state.cursor_index, 2);

    // 2. HexDumpView
    h.set_pane(ActivePane::HexDump);
    h.ui_state.right_pane = RightPane::HexDump16;
    h.press(KeyCode::Home, KeyModifiers::NONE);
    assert_eq!(h.ui_state.hex_cursor_index, 0);
    h.press(KeyCode::Up, KeyModifiers::NONE);
    assert_eq!(h.ui_state.hex_cursor_index, 0);
    h.press(KeyCode::Down, KeyModifiers::NONE);
    assert_eq!(h.ui_state.hex_cursor_index, 1);
    h.press(KeyCode::Char('j'), KeyModifiers::NONE);
    assert_eq!(h.ui_state.hex_cursor_index, 2);
    h.press(KeyCode::Char('k'), KeyModifiers::NONE);
    assert_eq!(h.ui_state.hex_cursor_index, 1);
    h.press(KeyCode::Up, KeyModifiers::NONE);
    assert_eq!(h.ui_state.hex_cursor_index, 0);

    h.press(KeyCode::PageDown, KeyModifiers::NONE);
    assert_eq!(h.ui_state.hex_cursor_index, 10);
    h.press(KeyCode::PageUp, KeyModifiers::NONE);
    assert_eq!(h.ui_state.hex_cursor_index, 0);
    h.press(KeyCode::Char('d'), KeyModifiers::CONTROL);
    assert_eq!(h.ui_state.hex_cursor_index, 10);
    h.press(KeyCode::Char('u'), KeyModifiers::CONTROL);
    assert_eq!(h.ui_state.hex_cursor_index, 0);

    let hex_last = (8192 / 16) - 1;
    h.press(KeyCode::End, KeyModifiers::NONE);
    assert_eq!(h.ui_state.hex_cursor_index, hex_last);
    h.press(KeyCode::Home, KeyModifiers::NONE);
    assert_eq!(h.ui_state.hex_cursor_index, 0);
    h.press(KeyCode::Char('G'), KeyModifiers::NONE);
    assert_eq!(h.ui_state.hex_cursor_index, hex_last);
    // [count]G in HexDump: 5G -> index 4
    h.press(KeyCode::Char('5'), KeyModifiers::NONE);
    h.press(KeyCode::Char('G'), KeyModifiers::SHIFT);
    assert_eq!(h.ui_state.hex_cursor_index, 4);

    // 3. SpritesView (1-col & 2-col)
    h.set_pane(ActivePane::Sprites);
    h.ui_state.right_pane = RightPane::Sprites1Col;
    h.press(KeyCode::Home, KeyModifiers::NONE);
    assert_eq!(h.ui_state.sprites_cursor_index, 0);
    h.press(KeyCode::Down, KeyModifiers::NONE);
    assert_eq!(h.ui_state.sprites_cursor_index, 1);
    h.press(KeyCode::Char('j'), KeyModifiers::NONE);
    assert_eq!(h.ui_state.sprites_cursor_index, 2);
    h.press(KeyCode::Up, KeyModifiers::NONE);
    assert_eq!(h.ui_state.sprites_cursor_index, 1);
    h.press(KeyCode::Char('k'), KeyModifiers::NONE);
    assert_eq!(h.ui_state.sprites_cursor_index, 0);
    h.press(KeyCode::PageDown, KeyModifiers::NONE);
    assert_eq!(h.ui_state.sprites_cursor_index, 10);
    h.press(KeyCode::PageUp, KeyModifiers::NONE);
    assert_eq!(h.ui_state.sprites_cursor_index, 0);
    let sprites_last = (8192 / 64) - 1;
    h.press(KeyCode::End, KeyModifiers::NONE);
    assert_eq!(h.ui_state.sprites_cursor_index, sprites_last);
    h.press(KeyCode::Home, KeyModifiers::NONE);
    h.press(KeyCode::Char('4'), KeyModifiers::NONE);
    h.press(KeyCode::Char('G'), KeyModifiers::NONE);
    assert_eq!(h.ui_state.sprites_cursor_index, 3);

    // 4. CharsetView (8-col & 4-col)
    h.set_pane(ActivePane::Charset);
    h.ui_state.right_pane = RightPane::Charset8Col;
    h.press(KeyCode::Home, KeyModifiers::NONE);
    assert_eq!(h.ui_state.charset_cursor_index, 0);
    h.press(KeyCode::Down, KeyModifiers::NONE);
    assert_eq!(h.ui_state.charset_cursor_index, 8);
    h.press(KeyCode::Char('j'), KeyModifiers::NONE);
    assert_eq!(h.ui_state.charset_cursor_index, 16);
    h.press(KeyCode::Up, KeyModifiers::NONE);
    assert_eq!(h.ui_state.charset_cursor_index, 8);
    h.press(KeyCode::Char('k'), KeyModifiers::NONE);
    assert_eq!(h.ui_state.charset_cursor_index, 0);
    h.press(KeyCode::PageDown, KeyModifiers::NONE);
    assert_eq!(h.ui_state.charset_cursor_index, 80);
    h.press(KeyCode::PageUp, KeyModifiers::NONE);
    assert_eq!(h.ui_state.charset_cursor_index, 0);
    let charset_last = (8192 / 8) - 1;
    h.press(KeyCode::End, KeyModifiers::NONE);
    assert_eq!(h.ui_state.charset_cursor_index, charset_last);
    h.press(KeyCode::Home, KeyModifiers::NONE);
    h.press(KeyCode::Char('3'), KeyModifiers::NONE);
    h.press(KeyCode::Char('G'), KeyModifiers::SHIFT);
    assert_eq!(h.ui_state.charset_cursor_index, 2);

    // 5. BitmapView (origin $0800 + 8192 bytes spans two 8192-byte aligned bitmap slots: 0 and 1)
    h.set_pane(ActivePane::Bitmap);
    h.press(KeyCode::Home, KeyModifiers::NONE);
    assert_eq!(h.ui_state.bitmap_cursor_index, 0);
    h.press(KeyCode::Down, KeyModifiers::NONE);
    assert_eq!(h.ui_state.bitmap_cursor_index, 1);
    h.press(KeyCode::Up, KeyModifiers::NONE);
    assert_eq!(h.ui_state.bitmap_cursor_index, 0);
    h.press(KeyCode::Char('j'), KeyModifiers::NONE);
    assert_eq!(h.ui_state.bitmap_cursor_index, 1);
    h.press(KeyCode::Char('k'), KeyModifiers::NONE);
    assert_eq!(h.ui_state.bitmap_cursor_index, 0);
    h.press(KeyCode::End, KeyModifiers::NONE);
    assert_eq!(h.ui_state.bitmap_cursor_index, 1);
    h.press(KeyCode::Home, KeyModifiers::NONE);
    h.press(KeyCode::Char('G'), KeyModifiers::NONE);
    assert_eq!(h.ui_state.bitmap_cursor_index, 1);
    h.press(KeyCode::Char('1'), KeyModifiers::NONE);
    h.press(KeyCode::Char('G'), KeyModifiers::SHIFT);
    assert_eq!(h.ui_state.bitmap_cursor_index, 0);

    // 6. BlocksView
    h.set_pane(ActivePane::Blocks);
    let blocks_len = BlocksView.len(&h.core.state);
    assert!(blocks_len >= 5);
    h.press(KeyCode::Home, KeyModifiers::NONE);
    assert_eq!(h.ui_state.blocks_list_state.selected(), Some(0));
    h.press(KeyCode::Down, KeyModifiers::NONE);
    assert_eq!(h.ui_state.blocks_list_state.selected(), Some(1));
    h.press(KeyCode::Char('j'), KeyModifiers::NONE);
    assert_eq!(h.ui_state.blocks_list_state.selected(), Some(2));
    h.press(KeyCode::Up, KeyModifiers::NONE);
    assert_eq!(h.ui_state.blocks_list_state.selected(), Some(1));
    h.press(KeyCode::Char('k'), KeyModifiers::NONE);
    assert_eq!(h.ui_state.blocks_list_state.selected(), Some(0));
    h.press(KeyCode::End, KeyModifiers::NONE);
    assert_eq!(
        h.ui_state.blocks_list_state.selected(),
        Some(blocks_len - 1)
    );
    h.press(KeyCode::Home, KeyModifiers::NONE);
    h.press(KeyCode::Char('G'), KeyModifiers::NONE);
    assert_eq!(
        h.ui_state.blocks_list_state.selected(),
        Some(blocks_len - 1)
    );
    h.press(KeyCode::Char('2'), KeyModifiers::NONE);
    h.press(KeyCode::Char('G'), KeyModifiers::SHIFT);
    assert_eq!(h.ui_state.blocks_list_state.selected(), Some(1));
    // Overflow clamping: 99999G -> blocks_len - 1
    for _ in 0..5 {
        h.press(KeyCode::Char('9'), KeyModifiers::NONE);
    }
    h.press(KeyCode::Char('G'), KeyModifiers::NONE);
    assert_eq!(
        h.ui_state.blocks_list_state.selected(),
        Some(blocks_len - 1)
    );
}

/// Pillar 2 (`DisassemblyView`): Checks block conversions, visual selections, immediate formats,
/// Lo/Hi packing, scopes, splitters, and collapsed blocks. Also checks labels, comments, enums,
/// operand jumps, and search.
#[test]
fn test_disassembly_view_shortcuts() {
    let mut h = ShortcutTestHarness::new();
    h.set_pane(ActivePane::Disassembly);

    // 1. Single-key & range block type conversions: b, w, a, p, s, c, ?, <, >, ,, ., E, d
    // Position at $0814 (NOPs at offset 20..24)
    let target_addr = Addr(0x0814);
    h.ui_state.cursor_index = h.line_index_for_addr(target_addr);
    h.press(KeyCode::Char('b'), KeyModifiers::NONE);
    assert_eq!(h.core.state.block_types[20], BlockType::DataByte);

    // Select 2 bytes ($0814..=$0815) with Shift+Down and test 2-byte block conversions
    h.ui_state.cursor_index = h.line_index_for_addr(target_addr);
    h.press(KeyCode::Down, KeyModifiers::SHIFT);
    h.press(KeyCode::Char('w'), KeyModifiers::NONE);
    assert_eq!(
        &h.core.state.block_types[20..22],
        &[BlockType::DataWord, BlockType::DataWord]
    );
    assert_eq!(h.ui_state.selection_start, None);

    h.ui_state.cursor_index = h.line_index_for_addr(target_addr);
    h.press(KeyCode::Char('a'), KeyModifiers::NONE);
    assert_eq!(
        &h.core.state.block_types[20..22],
        &[BlockType::Address, BlockType::Address]
    );

    // '<' (LoHiAddress) and '>' (HiLoAddress) with both NONE and SHIFT
    // Note: LoHi/HiLo split the 2-byte block into two 1-byte lines, so select 2 lines with Shift+Down when needed.
    for mods in [KeyModifiers::NONE, KeyModifiers::SHIFT] {
        h.ui_state.cursor_index = h.line_index_for_addr(target_addr);
        if h.core.state.disassembly[h.ui_state.cursor_index]
            .bytes
            .len()
            == 1
        {
            h.press(KeyCode::Down, KeyModifiers::SHIFT);
        }
        h.press(KeyCode::Char('<'), mods);
        assert_eq!(
            &h.core.state.block_types[20..22],
            &[BlockType::LoHiAddress, BlockType::LoHiAddress]
        );
        h.ui_state.cursor_index = h.line_index_for_addr(target_addr);
        h.press(KeyCode::Down, KeyModifiers::SHIFT);
        h.press(KeyCode::Char('>'), mods);
        assert_eq!(
            &h.core.state.block_types[20..22],
            &[BlockType::HiLoAddress, BlockType::HiLoAddress]
        );
    }

    // ',' (LoHiWord) and '.' (HiLoWord)
    h.ui_state.cursor_index = h.line_index_for_addr(target_addr);
    h.press(KeyCode::Down, KeyModifiers::SHIFT);
    h.press(KeyCode::Char(','), KeyModifiers::NONE);
    assert_eq!(
        &h.core.state.block_types[20..22],
        &[BlockType::LoHiWord, BlockType::LoHiWord]
    );
    h.ui_state.cursor_index = h.line_index_for_addr(target_addr);
    h.press(KeyCode::Down, KeyModifiers::SHIFT);
    h.press(KeyCode::Char('.'), KeyModifiers::NONE);
    assert_eq!(
        &h.core.state.block_types[20..22],
        &[BlockType::HiLoWord, BlockType::HiLoWord]
    );

    // 'p' (PetsciiText), 's' (ScreencodeText), 'E' (ExternalFile with NONE & SHIFT), '?' (Undefined with NONE & SHIFT), 'c' (Code)
    h.ui_state.cursor_index = h.line_index_for_addr(target_addr);
    h.press(KeyCode::Char('p'), KeyModifiers::NONE);
    assert_eq!(h.core.state.block_types[20], BlockType::PetsciiText);

    h.ui_state.cursor_index = h.line_index_for_addr(target_addr);
    h.press(KeyCode::Char('s'), KeyModifiers::NONE);
    assert_eq!(h.core.state.block_types[20], BlockType::ScreencodeText);

    for mods in [KeyModifiers::NONE, KeyModifiers::SHIFT] {
        h.ui_state.cursor_index = h.line_index_for_addr(target_addr);
        h.press(KeyCode::Char('E'), mods);
        assert_eq!(h.core.state.block_types[20], BlockType::ExternalFile);

        h.ui_state.cursor_index = h.line_index_for_addr(target_addr);
        h.press(KeyCode::Char('?'), mods);
        assert_eq!(h.core.state.block_types[20], BlockType::Undefined);
    }

    // Convert 20..22 back to Code with Shift+Down + 'c'
    h.ui_state.cursor_index = h.line_index_for_addr(target_addr);
    h.press(KeyCode::Down, KeyModifiers::SHIFT);
    h.press(KeyCode::Char('c'), KeyModifiers::NONE);
    assert_eq!(
        &h.core.state.block_types[20..22],
        &[BlockType::Code, BlockType::Code]
    );

    // Odd-byte selection on '<' (LoHiAddress) must fail validation and preserve selection_start
    h.ui_state.cursor_index = h.line_index_for_addr(Addr(0x0814));
    let sel_start = h.ui_state.cursor_index;
    h.press(KeyCode::Down, KeyModifiers::SHIFT);
    h.press(KeyCode::Down, KeyModifiers::SHIFT); // 3 NOPs = 3 bytes (odd)
    h.press(KeyCode::Char('<'), KeyModifiers::NONE);
    assert_eq!(
        h.ui_state.selection_start,
        Some(sel_start),
        "Selection must be preserved when odd-byte validation fails"
    );
    assert!(
        h.ui_state
            .status_bar
            .message
            .contains("requires even number of bytes")
    );
    h.press(KeyCode::Esc, KeyModifiers::NONE);
    assert_eq!(h.ui_state.selection_start, None);

    // 'd' (DisassembleAddress flow analysis) on DataByte at $0880 (offset 128..131: LDA #$55, RTS)
    assert_eq!(h.core.state.block_types[128], BlockType::DataByte);
    h.ui_state.cursor_index = h.line_index_for_addr(Addr(0x0880));
    h.press(KeyCode::Char('d'), KeyModifiers::NONE);
    assert_eq!(
        &h.core.state.block_types[128..131],
        &[BlockType::Code, BlockType::Code, BlockType::Code]
    );

    // 2. Visual Mode ('V' with SHIFT and NONE) and Shift+Down / Shift+Up Range Selection
    for v_mods in [KeyModifiers::SHIFT, KeyModifiers::NONE] {
        h.ui_state.cursor_index = h.line_index_for_addr(Addr(0x0814));
        h.press(KeyCode::Char('V'), v_mods);
        assert!(h.ui_state.is_visual_mode);
        assert_eq!(h.ui_state.selection_start, Some(h.ui_state.cursor_index));
        h.press(KeyCode::Char('j'), KeyModifiers::NONE);
        h.press(KeyCode::Char('b'), KeyModifiers::NONE);
        assert!(!h.ui_state.is_visual_mode);
        assert_eq!(h.ui_state.selection_start, None);
        assert_eq!(
            &h.core.state.block_types[20..22],
            &[BlockType::DataByte, BlockType::DataByte]
        );
        // Undo back to Code
        h.press(KeyCode::Char('u'), KeyModifiers::NONE);
        assert_eq!(
            &h.core.state.block_types[20..22],
            &[BlockType::Code, BlockType::Code]
        );
    }

    // Shift+Down twice then Shift+Up once selects 2 lines without is_visual_mode
    h.ui_state.cursor_index = h.line_index_for_addr(Addr(0x0814));
    let start_idx = h.ui_state.cursor_index;
    h.press(KeyCode::Down, KeyModifiers::SHIFT);
    h.press(KeyCode::Down, KeyModifiers::SHIFT);
    h.press(KeyCode::Up, KeyModifiers::SHIFT);
    assert!(!h.ui_state.is_visual_mode);
    assert_eq!(h.ui_state.selection_start, Some(start_idx));
    assert_eq!(h.ui_state.cursor_index, start_idx + 1);
    h.press(KeyCode::Char('b'), KeyModifiers::NONE);
    assert_eq!(h.ui_state.selection_start, None);
    assert_eq!(
        &h.core.state.block_types[20..22],
        &[BlockType::DataByte, BlockType::DataByte]
    );
    h.press(KeyCode::Char('u'), KeyModifiers::NONE);

    // 3. Immediate Mode Formatting ('i', 'I' with SHIFT & NONE) and Lo/Hi Packing ('[', ']')
    h.ui_state.cursor_index = h.line_index_for_addr(Addr(0x0800)); // LDA #$42
    h.press(KeyCode::Char('i'), KeyModifiers::NONE);
    assert_eq!(
        h.core
            .state
            .annotations
            .get(Location::Offset(0))
            .and_then(|e| e.immediate_format),
        Some(ImmediateFormat::InvertedHex)
    );
    h.press(KeyCode::Char('I'), KeyModifiers::SHIFT);
    assert_eq!(
        h.core
            .state
            .annotations
            .get(Location::Offset(0))
            .and_then(|e| e.immediate_format),
        Some(ImmediateFormat::Hex)
    );
    h.press(KeyCode::Char('i'), KeyModifiers::NONE);
    h.press(KeyCode::Char('I'), KeyModifiers::NONE);
    assert_eq!(
        h.core
            .state
            .annotations
            .get(Location::Offset(0))
            .and_then(|e| e.immediate_format),
        Some(ImmediateFormat::Hex)
    );

    // Pack Lo/Hi ('[') on $0800 (LDA #$42) and $0802 (LDX #$10) -> target $1042
    h.ui_state.cursor_index = h.line_index_for_addr(Addr(0x0800));
    h.press(KeyCode::Down, KeyModifiers::SHIFT);
    h.press(KeyCode::Char('['), KeyModifiers::NONE);
    assert_eq!(
        h.core
            .state
            .annotations
            .get(Location::Offset(0))
            .and_then(|e| e.immediate_format),
        Some(ImmediateFormat::LowByte(Addr(0x1042)))
    );
    assert_eq!(
        h.core
            .state
            .annotations
            .get(Location::Offset(2))
            .and_then(|e| e.immediate_format),
        Some(ImmediateFormat::HighByte(Addr(0x1042)))
    );
    h.press(KeyCode::Char('u'), KeyModifiers::NONE);

    // Pack Hi/Lo (']') on $0800 (LDA #$42) and $0802 (LDX #$10) -> target $4210
    h.ui_state.cursor_index = h.line_index_for_addr(Addr(0x0800));
    h.press(KeyCode::Down, KeyModifiers::SHIFT);
    h.press(KeyCode::Char(']'), KeyModifiers::NONE);
    assert_eq!(
        h.core
            .state
            .annotations
            .get(Location::Offset(0))
            .and_then(|e| e.immediate_format),
        Some(ImmediateFormat::HighByte(Addr(0x4210)))
    );
    assert_eq!(
        h.core
            .state
            .annotations
            .get(Location::Offset(2))
            .and_then(|e| e.immediate_format),
        Some(ImmediateFormat::LowByte(Addr(0x4210)))
    );
    h.press(KeyCode::Char('u'), KeyModifiers::NONE);

    // 4. Scopes: 'r' (AddScope), Alt+Down (expand), Alt+Up (shrink), Delete (RemoveScope)
    // Position at $0810 (LDA #$99, followed by NOP at $0812, RTS at $0813)
    h.ui_state.cursor_index = h.line_index_for_addr(Addr(0x0810));
    h.press(KeyCode::Char('r'), KeyModifiers::NONE);
    assert_eq!(
        h.core
            .state
            .annotations
            .get(Location::Offset(0x10))
            .and_then(|e| e.scope),
        Some(0x13),
        "'r' at $0810 must create a scope ending at RTS ($0813)"
    );

    // Regression test for Bug 1: Alt+Down expands scope end to $0814, and Alt+Up shrinks to $0813.
    h.ui_state.cursor_index = h.line_index_for_addr(Addr(0x0810));
    h.press(KeyCode::Down, KeyModifiers::ALT);
    assert_eq!(
        h.core
            .state
            .annotations
            .get(Location::Offset(0x10))
            .and_then(|e| e.scope),
        Some(0x14),
        "Alt+Down must expand scope boundary from $0813 to $0814"
    );
    h.press(KeyCode::Up, KeyModifiers::ALT);
    assert_eq!(
        h.core
            .state
            .annotations
            .get(Location::Offset(0x10))
            .and_then(|e| e.scope),
        Some(0x13),
        "Alt+Up must shrink scope boundary from $0814 back to $0813"
    );

    // Delete on the scope boundary line (.proc) removes the scope
    let formatter = h.core.state.formatter();
    let (_, scope_start_mnemonic, _) = formatter
        .format_scope_start(None)
        .expect("formatter must have scope start");
    let scope_line_idx = h
        .core
        .state
        .disassembly
        .iter()
        .position(|l| l.mnemonic == scope_start_mnemonic)
        .expect("scope start line must exist in disassembly");
    h.ui_state.cursor_index = scope_line_idx;
    h.press(KeyCode::Delete, KeyModifiers::NONE);
    assert_eq!(
        h.core
            .state
            .annotations
            .get(Location::Offset(0x10))
            .and_then(|e| e.scope),
        None,
        "Delete on scope boundary line must remove the scope"
    );

    // 5. External Address Exclusion: Delete on external label line ($FFD2)
    h.core.state.settings.all_labels = true;
    h.core.state.disassemble();
    let ext_line_idx = h
        .core
        .state
        .disassembly
        .iter()
        .position(|l| l.external_label_address == Some(Addr(0xFFD2)))
        .expect("external label line for $FFD2 must exist");
    h.ui_state.cursor_index = ext_line_idx;
    h.press(KeyCode::Delete, KeyModifiers::NONE);
    assert!(
        h.core
            .state
            .user_excluded_addresses
            .contains(&Location::external_base(Addr(0xFFD2))),
        "Delete on external label line must exclude $FFD2"
    );
    h.press(KeyCode::Char('u'), KeyModifiers::NONE);
    assert!(
        !h.core
            .state
            .user_excluded_addresses
            .contains(&Location::external_base(Addr(0xFFD2)))
    );
    h.core.state.settings.all_labels = false;
    h.core.state.disassemble();

    // 6. Splitters ('|' with NONE & SHIFT) and Collapsed Blocks (Ctrl+k)
    for mods in [KeyModifiers::NONE, KeyModifiers::SHIFT] {
        h.ui_state.cursor_index = h.line_index_for_addr(Addr(0x0810));
        h.press(KeyCode::Char('|'), mods);
        assert!(h.core.state.splitters.contains(&Location::Offset(0x10)));
        h.ui_state.cursor_index = h.line_index_for_addr(Addr(0x0810));
        h.press(KeyCode::Char('|'), mods);
        assert!(!h.core.state.splitters.contains(&Location::Offset(0x10)));
    }

    h.ui_state.cursor_index = h.line_index_for_addr(Addr(0x0800));
    h.press(KeyCode::Char('k'), KeyModifiers::CONTROL);
    assert!(
        !h.core.state.collapsed_blocks.is_empty(),
        "Ctrl+k must collapse current block"
    );
    h.press(KeyCode::Char('k'), KeyModifiers::CONTROL);
    assert!(
        h.core.state.collapsed_blocks.is_empty(),
        "Second Ctrl+k must expand current block"
    );

    // 7. Labels (`l`), Side Comments (`;`), Line Comments (`:`), Apply Enum (`e`)
    h.ui_state.cursor_index = h.line_index_for_addr(Addr(0x0810));
    h.press(KeyCode::Char('l'), KeyModifiers::NONE);
    let title = h.active_dialog_title().expect("'l' must open LabelDialog");
    assert!(title.contains("Enter Label Name"));
    for ch in "sub_0810".chars() {
        h.press(KeyCode::Char(ch), KeyModifiers::NONE);
    }
    h.press(KeyCode::Enter, KeyModifiers::NONE);
    assert!(h.ui_state.active_dialog.is_none());
    assert!(
        h.core
            .state
            .labels
            .get(&Location::Offset(0x10))
            .is_some_and(|v| v.iter().any(|l| l.name == "sub_0810"))
    );

    // `;` Side Comment
    h.ui_state.cursor_index = h.line_index_for_addr(Addr(0x0810));
    h.press(KeyCode::Char(';'), KeyModifiers::NONE);
    let title = h
        .active_dialog_title()
        .expect("';' must open Side CommentDialog");
    assert!(title.contains("Side Comment"));
    for ch in "my side note".chars() {
        h.press(KeyCode::Char(ch), KeyModifiers::NONE);
    }
    h.press(KeyCode::Enter, KeyModifiers::NONE);
    assert!(h.ui_state.active_dialog.is_none());
    assert_eq!(
        h.core
            .state
            .annotations
            .get(Location::Offset(0x10))
            .and_then(|e| e.user_side_comment.as_deref()),
        Some("my side note")
    );

    // ':' Line Comment
    h.ui_state.cursor_index = h.line_index_for_addr(Addr(0x0810));
    h.press(KeyCode::Char(':'), KeyModifiers::SHIFT);
    let title = h
        .active_dialog_title()
        .expect("':' must open Line CommentDialog");
    assert!(title.contains("Line Comment"));
    for ch in "header note".chars() {
        h.press(KeyCode::Char(ch), KeyModifiers::NONE);
    }
    h.press(KeyCode::Enter, KeyModifiers::NONE);
    assert!(h.ui_state.active_dialog.is_none());
    assert_eq!(
        h.core
            .state
            .annotations
            .get(Location::Offset(0x10))
            .and_then(|e| e.user_line_comment.as_deref()),
        Some("header note")
    );

    // 'e' ApplyEnumDialog
    h.ui_state.cursor_index = h.line_index_for_addr(Addr(0x0800));
    h.press(KeyCode::Char('e'), KeyModifiers::NONE);
    let title = h
        .active_dialog_title()
        .expect("'e' must open ApplyEnumDialog");
    assert!(title.contains("Apply Enum"));
    h.press(KeyCode::Esc, KeyModifiers::NONE);
    assert!(h.ui_state.active_dialog.is_none());

    // 8. Jump to Operand (Enter) & Navigate Back (Backspace)
    let jsr_idx = h.line_index_for_addr(Addr(0x0804)); // JSR $0810
    h.ui_state.cursor_index = jsr_idx;
    h.press(KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(
        h.core.state.disassembly[h.ui_state.cursor_index].address,
        Addr(0x0810),
        "Enter on JSR $0810 must jump to $0810"
    );
    h.press(KeyCode::Backspace, KeyModifiers::NONE);
    assert_eq!(
        h.core.state.disassembly[h.ui_state.cursor_index].address,
        Addr(0x0804),
        "Backspace must navigate back to caller $0804"
    );

    // Enter on JSR $0820 ($0807)
    h.ui_state.cursor_index = h.line_index_for_addr(Addr(0x0807));
    h.press(KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(
        h.core.state.disassembly[h.ui_state.cursor_index].address,
        Addr(0x0820),
        "Enter on JMP $0820 must jump to $0820"
    );
    h.press(KeyCode::Backspace, KeyModifiers::NONE);
    assert_eq!(
        h.core.state.disassembly[h.ui_state.cursor_index].address,
        Addr(0x0807)
    );

    // 9. Unified Search: '/' inline Vim search, Ctrl+f modal SearchDialog, n, N, F3, Shift+F3, & collapsed block search
    h.ui_state.cursor_index = h.line_index_for_addr(Addr(0x0800));
    h.press(KeyCode::Char('/'), KeyModifiers::NONE);
    assert!(
        h.ui_state.vim_search_active,
        "'/' must activate inline vim_search_active"
    );
    assert!(
        h.ui_state.active_dialog.is_none(),
        "'/' must NOT open modal SearchDialog"
    );
    for ch in "#$77".chars() {
        h.press(KeyCode::Char(ch), KeyModifiers::NONE);
    }
    h.press(KeyCode::Enter, KeyModifiers::NONE);
    assert!(!h.ui_state.vim_search_active);
    assert_eq!(h.ui_state.last_search_query, "#$77");
    assert_eq!(
        h.core.state.disassembly[h.ui_state.cursor_index].address,
        Addr(0x0820),
        "Inline Vim search for '#$77' from $0800 must land on LDA #$77 at $0820"
    );

    // Modal SearchDialog via Ctrl+f
    h.ui_state.cursor_index = h.line_index_for_addr(Addr(0x0800));
    h.press(KeyCode::Char('f'), KeyModifiers::CONTROL);
    let title = h
        .active_dialog_title()
        .expect("Ctrl+f must open SearchDialog");
    assert!(title.contains("Search"));
    // Clear previous query with Backspace and type "99" (matches LDA #$99 at $0810)
    for _ in 0..8 {
        h.press(KeyCode::Backspace, KeyModifiers::NONE);
    }
    h.press(KeyCode::Char('9'), KeyModifiers::NONE);
    h.press(KeyCode::Char('9'), KeyModifiers::NONE);
    h.press(KeyCode::Enter, KeyModifiers::NONE);
    assert!(
        h.ui_state.active_dialog.is_none(),
        "Enter in SearchDialog must close the dialog via FindNext.closes_dialog()"
    );
    assert_eq!(
        h.core.state.disassembly[h.ui_state.cursor_index].address,
        Addr(0x0810),
        "SearchDialog Enter for '99' must jump to $0810 (LDA #$99)"
    );

    // Next / Previous match: n, N (SHIFT and NONE), F3, Shift+F3
    h.ui_state.last_search_query = "NOP".to_string();
    h.core.view.last_search_query = "NOP".to_string();
    h.ui_state.cursor_index = h.line_index_for_addr(Addr(0x0800));
    h.press(KeyCode::Char('n'), KeyModifiers::NONE);
    let first_nop_addr = h.core.state.disassembly[h.ui_state.cursor_index].address;
    assert_eq!(first_nop_addr, Addr(0x080D));

    h.press(KeyCode::F(3), KeyModifiers::NONE);
    let second_nop_addr = h.core.state.disassembly[h.ui_state.cursor_index].address;
    assert_eq!(second_nop_addr, Addr(0x080E));

    h.press(KeyCode::Char('N'), KeyModifiers::SHIFT);
    assert_eq!(
        h.core.state.disassembly[h.ui_state.cursor_index].address,
        first_nop_addr
    );

    h.press(KeyCode::Char('n'), KeyModifiers::NONE);
    assert_eq!(
        h.core.state.disassembly[h.ui_state.cursor_index].address,
        second_nop_addr
    );

    h.press(KeyCode::Char('N'), KeyModifiers::NONE);
    assert_eq!(
        h.core.state.disassembly[h.ui_state.cursor_index].address,
        first_nop_addr
    );

    h.press(KeyCode::F(3), KeyModifiers::NONE);
    assert_eq!(
        h.core.state.disassembly[h.ui_state.cursor_index].address,
        second_nop_addr
    );

    h.press(KeyCode::F(3), KeyModifiers::SHIFT);
    assert_eq!(
        h.core.state.disassembly[h.ui_state.cursor_index].address,
        first_nop_addr
    );

    // Search inside a collapsed block via TUI
    // Collapse offsets (16, 19) ($0810..=$0813 containing LDA #$99) while cursor is at $0800
    h.core.state.collapsed_blocks.push((16, 19));
    h.core.state.disassemble();
    h.ui_state.cursor_index = h.line_index_for_addr(Addr(0x0800));
    h.press(KeyCode::Char('/'), KeyModifiers::NONE);
    h.press(KeyCode::Char('9'), KeyModifiers::NONE);
    h.press(KeyCode::Char('9'), KeyModifiers::NONE);
    h.press(KeyCode::Enter, KeyModifiers::NONE);
    let landed_line = &h.core.state.disassembly[h.ui_state.cursor_index];
    assert!(
        landed_line.is_collapsed && landed_line.address == Addr(0x0810),
        "Search for '99' must match inside collapsed block at $0810, landed on {landed_line:?}"
    );
}

/// Pillar 2 (`DisassemblyView` — Symbolic Offsets): Checks `-`, `+`, `=`, and undo/redo (`u`,
/// `Ctrl+r`). Also checks `o` (`SymbolicOffsetDialog` validation and queue promotion), `l`
/// (`LabelDialog` expressions), and Visual Mode `LoHiAddress` nudging.
#[test]
fn test_symbolic_offset_workflow_end_to_end() {
    let mut h = ShortcutTestHarness::new();
    h.set_pane(ActivePane::Disassembly);

    // Prepare $0800..$080A:
    // $0800: STA $FC (85 FC)
    // $0802: LDA $081F,X (BD 1F 08)
    // $0805: RTS (60)
    // $0806..=$0809: 2-entry LoHiAddress RTS dispatch table ($080F, $081F -> 0F 1F 08 08)
    h.core.state.raw_data[0..10]
        .copy_from_slice(&[0x85, 0xFC, 0xBD, 0x1F, 0x08, 0x60, 0x0F, 0x1F, 0x08, 0x08]);
    h.core.state.block_types[0..6].fill(BlockType::Code);
    h.core.state.block_types[6..10].fill(BlockType::LoHiAddress);
    h.core.state.labels.insert(
        Location::external_base(Addr(0x00FB)),
        vec![Label {
            name: "zp_ptr".to_string(),
            kind: LabelKind::User,
            label_type: LabelType::UserDefined,
        }],
    );
    h.core.state.labels.insert(
        Location::Offset(0x20),
        vec![Label {
            name: "table_0820".to_string(),
            kind: LabelKind::User,
            label_type: LabelType::UserDefined,
        }],
    );
    h.core.state.settings.all_labels = true;
    h.core.state.perform_analysis();

    // 1. '-', '+' (SHIFT & NONE), '=' (NONE), and Undo ('u') / Redo ('Ctrl+r') on $0802 (LDA $081F,X)
    h.ui_state.cursor_index = h.line_index_for_addr(Addr(0x0802));
    h.press(KeyCode::Char('-'), KeyModifiers::NONE);
    assert_eq!(
        h.core
            .state
            .annotations
            .get(Location::Offset(2))
            .and_then(|e| e.operand_offset)
            .map(|s| (s.base, s.offset)),
        Some((SymbolicOffsetBase::Location(Location::Offset(0x20)), -1))
    );

    // '+' with SHIFT brings offset back to 0 (None)
    h.ui_state.cursor_index = h.line_index_for_addr(Addr(0x0802));
    h.press(KeyCode::Char('+'), KeyModifiers::SHIFT);
    assert_eq!(
        h.core
            .state
            .annotations
            .get(Location::Offset(2))
            .and_then(|e| e.operand_offset),
        None
    );

    // '+' with NONE -> +1 ($081E + 1), '=' with NONE -> +2 ($081D + 2)
    h.ui_state.cursor_index = h.line_index_for_addr(Addr(0x0802));
    h.press(KeyCode::Char('+'), KeyModifiers::NONE);
    assert_eq!(
        h.core
            .state
            .annotations
            .get(Location::Offset(2))
            .and_then(|e| e.operand_offset)
            .map(|s| (s.base, s.offset)),
        Some((SymbolicOffsetBase::Location(Location::Offset(0x1E)), 1))
    );
    h.ui_state.cursor_index = h.line_index_for_addr(Addr(0x0802));
    h.press(KeyCode::Char('='), KeyModifiers::NONE);
    assert_eq!(
        h.core
            .state
            .annotations
            .get(Location::Offset(2))
            .and_then(|e| e.operand_offset)
            .map(|s| (s.base, s.offset)),
        Some((SymbolicOffsetBase::Location(Location::Offset(0x1D)), 2))
    );

    // Undo ('u') and Redo ('Ctrl+r')
    h.press(KeyCode::Char('u'), KeyModifiers::NONE);
    assert_eq!(
        h.core
            .state
            .annotations
            .get(Location::Offset(2))
            .and_then(|e| e.operand_offset)
            .map(|s| (s.base, s.offset)),
        Some((SymbolicOffsetBase::Location(Location::Offset(0x1E)), 1))
    );
    h.press(KeyCode::Char('r'), KeyModifiers::CONTROL);
    assert_eq!(
        h.core
            .state
            .annotations
            .get(Location::Offset(2))
            .and_then(|e| e.operand_offset)
            .map(|s| (s.base, s.offset)),
        Some((SymbolicOffsetBase::Location(Location::Offset(0x1D)), 2))
    );

    // 2. `o` opens SymbolicOffsetDialog: invalid Enter stays open, and valid Enter promotes dialog_queue.
    h.ui_state.cursor_index = h.line_index_for_addr(Addr(0x0802));
    h.press(KeyCode::Char('o'), KeyModifiers::NONE);
    let sym_title = h
        .active_dialog_title()
        .expect("'o' must open SymbolicOffsetDialog");
    assert!(sym_title.contains("Symbolic Offset for $081F"));

    // Queue ShortcutsDialog behind SymbolicOffsetDialog
    h.ui_state
        .dialog_queue
        .push(Box::new(ShortcutsDialog::new()));

    // Type invalid "+ 99" onto the pre-filled expression and press Enter -> MUST stay open!
    for ch in " + 99".chars() {
        h.press(KeyCode::Char(ch), KeyModifiers::NONE);
    }
    h.press(KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(
        h.ui_state.dialog_queue.len(),
        1,
        "Invalid Enter in SymbolicOffsetDialog must NOT close dialog or drain dialog_queue"
    );
    assert!(
        h.active_dialog_title()
            .is_some_and(|t| t.contains("Symbolic Offset for $081F"))
    );

    // Clear input and enter valid `"table_0820 - $1"`, then press Enter -> closes & promotes ShortcutsDialog!
    for _ in 0..32 {
        h.press(KeyCode::Backspace, KeyModifiers::NONE);
    }
    for ch in "table_0820 - $1".chars() {
        h.press(KeyCode::Char(ch), KeyModifiers::NONE);
    }
    h.press(KeyCode::Enter, KeyModifiers::NONE);
    assert!(
        h.ui_state.dialog_queue.is_empty(),
        "Valid Enter in SymbolicOffsetDialog must promote queued dialog via closes_dialog()"
    );
    assert!(
        h.active_dialog_title()
            .is_some_and(|t| t.contains("Keyboard Shortcuts")),
        "Queued ShortcutsDialog must be promoted after SymbolicOffsetDialog submits"
    );
    h.dismiss_dialog();
    assert_eq!(
        h.core
            .state
            .annotations
            .get(Location::Offset(2))
            .and_then(|e| e.operand_offset),
        Some(SymbolicOffset {
            base: SymbolicOffsetBase::Location(Location::Offset(0x20)),
            offset: -1,
            radix: OffsetRadix::Hex,
        })
    );

    // 3. 'l' on external equate `$00FC`, typing `"zp_ptr + 1"` + Enter -> applies Tier 2 address_offset!
    let ext_fc_idx = h
        .core
        .state
        .disassembly
        .iter()
        .position(|l| l.external_label_address == Some(Addr(0x00FC)))
        .expect("zpa_FC equate must exist in preamble");
    h.ui_state.cursor_index = ext_fc_idx;
    h.press(KeyCode::Char('l'), KeyModifiers::NONE);
    for _ in 0..16 {
        h.press(KeyCode::Backspace, KeyModifiers::NONE);
    }
    for ch in "zp_ptr + 1".chars() {
        h.press(KeyCode::Char(ch), KeyModifiers::NONE);
    }
    h.press(KeyCode::Enter, KeyModifiers::NONE);
    assert!(h.ui_state.active_dialog.is_none());
    assert_eq!(
        h.core
            .state
            .annotations
            .get(Location::external_base(Addr(0x00FC)))
            .and_then(|e| e.address_offset),
        Some(SymbolicOffset {
            base: SymbolicOffsetBase::Location(Location::external_base(Addr(0x00FB))),
            offset: 1,
            radix: OffsetRadix::Decimal,
        })
    );

    // 4. Visual Mode (`Shift+V`) across both halves of `LoHiAddress` table ($0806..=$0809) + `-` twice!
    h.ui_state.cursor_index = h.line_index_for_addr(Addr(0x0806));
    h.press(KeyCode::Char('V'), KeyModifiers::SHIFT);
    h.press(KeyCode::Down, KeyModifiers::NONE);
    h.press(KeyCode::Char('-'), KeyModifiers::NONE);
    assert!(h.ui_state.is_visual_mode);
    assert_eq!(
        h.core
            .state
            .annotations
            .get(Location::Offset(6))
            .and_then(|e| e.operand_offset)
            .map(|s| (s.base, s.offset)),
        Some((SymbolicOffsetBase::Location(Location::Offset(0x10)), -1))
    );
    assert_eq!(
        h.core
            .state
            .annotations
            .get(Location::Offset(7))
            .and_then(|e| e.operand_offset)
            .map(|s| (s.base, s.offset)),
        Some((SymbolicOffsetBase::Location(Location::Offset(0x20)), -1))
    );
    // Second `-` press without re-selecting advances to `-2`!
    h.press(KeyCode::Char('-'), KeyModifiers::NONE);
    assert_eq!(
        h.core
            .state
            .annotations
            .get(Location::Offset(6))
            .and_then(|e| e.operand_offset)
            .map(|s| s.offset),
        Some(-2)
    );
}

/// Pillar 2 (`HexDumpView`): Checks byte-column navigation, row wrapping, text mode cycling
/// (`m`/`M`), and visual selection. Also checks `'b'` byte conversion and `Enter` jump to
/// `DisassemblyView`.
#[test]
fn test_hexdump_view_shortcuts() {
    let mut h = ShortcutTestHarness::new();
    h.set_pane(ActivePane::HexDump);
    h.ui_state.right_pane = RightPane::HexDump16;
    h.ui_state.hex_cursor_index = 0;
    h.ui_state.hex_col_cursor = 0;

    // 1. Byte column movement & row wrapping (Right/l, Left/h)
    h.press(KeyCode::Right, KeyModifiers::NONE);
    assert_eq!(h.ui_state.hex_col_cursor, 1);
    h.press(KeyCode::Char('l'), KeyModifiers::NONE);
    assert_eq!(h.ui_state.hex_col_cursor, 2);
    h.press(KeyCode::Left, KeyModifiers::NONE);
    assert_eq!(h.ui_state.hex_col_cursor, 1);
    h.press(KeyCode::Char('h'), KeyModifiers::NONE);
    assert_eq!(h.ui_state.hex_col_cursor, 0);

    // Wrap from col 15 -> row 1, col 0, and back
    h.ui_state.hex_col_cursor = 15;
    h.press(KeyCode::Right, KeyModifiers::NONE);
    assert_eq!(h.ui_state.hex_cursor_index, 1);
    assert_eq!(h.ui_state.hex_col_cursor, 0);
    h.press(KeyCode::Left, KeyModifiers::NONE);
    assert_eq!(h.ui_state.hex_cursor_index, 0);
    assert_eq!(h.ui_state.hex_col_cursor, 15);
    h.ui_state.hex_col_cursor = 0;

    // 2. Mode cycling: 'm' (Next) and 'M' (Prev with SHIFT and NONE)
    assert_eq!(
        h.ui_state.hexdump_view_mode,
        HexdumpViewMode::ScreencodeShifted
    );
    h.press(KeyCode::Char('m'), KeyModifiers::NONE);
    assert_eq!(
        h.ui_state.hexdump_view_mode,
        HexdumpViewMode::ScreencodeUnshifted
    );
    h.press(KeyCode::Char('M'), KeyModifiers::SHIFT);
    assert_eq!(
        h.ui_state.hexdump_view_mode,
        HexdumpViewMode::ScreencodeShifted
    );
    h.press(KeyCode::Char('m'), KeyModifiers::NONE);
    h.press(KeyCode::Char('M'), KeyModifiers::NONE);
    assert_eq!(
        h.ui_state.hexdump_view_mode,
        HexdumpViewMode::ScreencodeShifted
    );

    // 3. Visual Mode ('V' with SHIFT & NONE) + 'b' conversion & state-sync regression check
    for v_mods in [KeyModifiers::SHIFT, KeyModifiers::NONE] {
        h.core.state.block_types[0..4].fill(BlockType::Code);
        h.core.state.disassemble();
        h.ui_state.hex_cursor_index = 0;
        h.ui_state.hex_col_cursor = 0;

        h.press(KeyCode::Char('V'), v_mods);
        assert!(h.ui_state.is_visual_mode);
        assert_eq!(h.ui_state.hex_selection_start, Some(0));
        h.press(KeyCode::Right, KeyModifiers::NONE);
        h.press(KeyCode::Right, KeyModifiers::NONE); // 3 bytes: 0..=2
        h.press(KeyCode::Char('b'), KeyModifiers::NONE);

        assert_eq!(
            &h.core.state.block_types[0..=2],
            &[
                BlockType::DataByte,
                BlockType::DataByte,
                BlockType::DataByte
            ]
        );
        assert!(
            !h.ui_state.is_visual_mode,
            "is_visual_mode must remain false after 'b' in HexDumpView"
        );
        assert_eq!(
            h.ui_state.hex_selection_start, None,
            "hex_selection_start must remain None after 'b' in HexDumpView"
        );
        assert_eq!(h.ui_state.selection_start, None);
    }

    // Shift+Right / Shift+Left / Shift+Down / Shift+Up selection + Esc
    h.ui_state.hex_cursor_index = 0;
    h.ui_state.hex_col_cursor = 0;
    h.press(KeyCode::Right, KeyModifiers::SHIFT);
    assert_eq!(h.ui_state.hex_selection_start, Some(0));
    assert_eq!(h.ui_state.hex_col_cursor, 1);
    h.press(KeyCode::Down, KeyModifiers::SHIFT);
    assert_eq!(h.ui_state.hex_cursor_index, 1);
    h.press(KeyCode::Up, KeyModifiers::SHIFT);
    assert_eq!(h.ui_state.hex_cursor_index, 0);
    h.press(KeyCode::Left, KeyModifiers::SHIFT);
    assert_eq!(h.ui_state.hex_col_cursor, 0);
    h.press(KeyCode::Esc, KeyModifiers::NONE);
    assert_eq!(h.ui_state.hex_selection_start, None);

    // Home and End clear non-visual Shift+Right selection. Visual mode keeps the anchor across End.
    h.ui_state.hex_cursor_index = 0;
    h.ui_state.hex_col_cursor = 2;
    h.press(KeyCode::Right, KeyModifiers::SHIFT);
    assert_eq!(h.ui_state.hex_selection_start, Some(0));
    h.press(KeyCode::End, KeyModifiers::NONE);
    assert_eq!(h.ui_state.hex_selection_start, None);
    assert_eq!(h.ui_state.selection_start, None);

    h.ui_state.hex_cursor_index = 0;
    h.press(KeyCode::Char('V'), KeyModifiers::SHIFT);
    h.press(KeyCode::End, KeyModifiers::NONE);
    assert_eq!(h.ui_state.hex_selection_start, Some(0));
    h.press(KeyCode::Esc, KeyModifiers::NONE);
    assert_eq!(h.ui_state.hex_selection_start, None);

    // 4. Enter jumps to Disassembly at the selected byte address
    h.ui_state.hex_cursor_index = 1; // $0810
    h.ui_state.hex_col_cursor = 0;
    h.press(KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(h.ui_state.active_pane, ActivePane::Disassembly);
    assert_eq!(
        h.core.state.disassembly[h.ui_state.cursor_index].address,
        Addr(0x0810)
    );
}

/// Pillar 2 (`SpritesView`): Checks 2-column and 1-column sprite navigation, visual selection,
/// `'m'` multicolor toggle, `'b'` 64-byte conversion, and `Enter` jump to `DisassemblyView`.
#[test]
fn test_sprites_view_shortcuts() {
    let mut h = ShortcutTestHarness::new();
    h.set_pane(ActivePane::Sprites);
    h.ui_state.right_pane = RightPane::Sprites2Col;
    h.ui_state.sprites_cursor_index = 0;

    // 1. 2-Column navigation: Right/l (+1), Left/h (-1), Down/j (+2), Up/k (-2)
    h.press(KeyCode::Right, KeyModifiers::NONE);
    assert_eq!(h.ui_state.sprites_cursor_index, 1);
    h.press(KeyCode::Left, KeyModifiers::NONE);
    assert_eq!(h.ui_state.sprites_cursor_index, 0);
    h.press(KeyCode::Char('l'), KeyModifiers::NONE);
    assert_eq!(h.ui_state.sprites_cursor_index, 1);
    h.press(KeyCode::Char('h'), KeyModifiers::NONE);
    assert_eq!(h.ui_state.sprites_cursor_index, 0);
    h.press(KeyCode::Down, KeyModifiers::NONE);
    assert_eq!(h.ui_state.sprites_cursor_index, 2);
    h.press(KeyCode::Up, KeyModifiers::NONE);
    assert_eq!(h.ui_state.sprites_cursor_index, 0);

    // Shift+Arrows in 2-col mode
    h.press(KeyCode::Right, KeyModifiers::SHIFT);
    assert_eq!(h.ui_state.sprites_selection_start, Some(0));
    assert_eq!(h.ui_state.sprites_cursor_index, 1);
    assert_eq!(
        h.core.state.disassembly[h
            .ui_state
            .selection_start
            .expect("2-sprite Shift+Right must set selection_start")]
        .address,
        Addr(0x0800)
    );
    assert_eq!(
        h.core.state.disassembly[h.ui_state.cursor_index].address,
        Addr(0x087F),
        "2-sprite Shift+Right must span all 128 bytes ($0800..=$087F), not stop at $0840"
    );
    h.press(KeyCode::Down, KeyModifiers::SHIFT);
    assert_eq!(h.ui_state.sprites_cursor_index, 3);
    h.press(KeyCode::Up, KeyModifiers::SHIFT);
    assert_eq!(h.ui_state.sprites_cursor_index, 1);
    h.press(KeyCode::Left, KeyModifiers::SHIFT);
    assert_eq!(h.ui_state.sprites_cursor_index, 0);
    h.press(KeyCode::Esc, KeyModifiers::NONE);
    assert_eq!(h.ui_state.sprites_selection_start, None);
    assert_eq!(h.ui_state.selection_start, None);

    // Single-sprite 'V' spans all 64 bytes of Sprite 1 ($0840..=$087F)
    h.ui_state.sprites_cursor_index = 1;
    h.press(KeyCode::Char('V'), KeyModifiers::SHIFT);
    assert_eq!(h.ui_state.sprites_selection_start, Some(1));
    assert_eq!(
        h.core.state.disassembly[h.ui_state.cursor_index].address,
        Addr(0x0840)
    );
    assert_eq!(
        h.core.state.disassembly[h
            .ui_state
            .selection_start
            .expect("single-sprite 'V' must set selection_start")]
        .address,
        Addr(0x087F)
    );
    h.press(KeyCode::Esc, KeyModifiers::NONE);
    assert_eq!(h.ui_state.sprites_selection_start, None);
    assert_eq!(h.ui_state.selection_start, None);

    // End, Home, and G clear non-visual Shift+Right selection. Visual mode keeps the anchor across End.
    h.ui_state.sprites_cursor_index = 1;
    h.press(KeyCode::Right, KeyModifiers::SHIFT);
    assert_eq!(h.ui_state.sprites_selection_start, Some(1));
    h.press(KeyCode::End, KeyModifiers::NONE);
    assert_eq!(h.ui_state.sprites_selection_start, None);
    assert_eq!(h.ui_state.selection_start, None);

    h.ui_state.sprites_cursor_index = 2;
    h.press(KeyCode::Char('V'), KeyModifiers::SHIFT);
    h.press(KeyCode::End, KeyModifiers::NONE);
    assert_eq!(h.ui_state.sprites_selection_start, Some(2));
    h.press(KeyCode::Esc, KeyModifiers::NONE);
    assert_eq!(h.ui_state.sprites_selection_start, None);

    // 2. 1-Column navigation & Shift+Down / Shift+Up
    h.ui_state.right_pane = RightPane::Sprites1Col;
    h.ui_state.sprites_cursor_index = 0;
    h.press(KeyCode::Down, KeyModifiers::SHIFT);
    assert_eq!(h.ui_state.sprites_selection_start, Some(0));
    assert_eq!(h.ui_state.sprites_cursor_index, 1);
    h.press(KeyCode::Up, KeyModifiers::SHIFT);
    assert_eq!(h.ui_state.sprites_cursor_index, 0);
    h.press(KeyCode::Esc, KeyModifiers::NONE);
    assert_eq!(h.ui_state.sprites_selection_start, None);

    // 3. 'm' toggles sprite_multicolor_mode
    assert!(!h.ui_state.sprite_multicolor_mode);
    h.press(KeyCode::Char('m'), KeyModifiers::NONE);
    assert!(h.ui_state.sprite_multicolor_mode);
    h.press(KeyCode::Char('m'), KeyModifiers::NONE);
    assert!(!h.ui_state.sprite_multicolor_mode);

    // 4. Visual mode ('V' with SHIFT & NONE) + 'b' converts 64-byte sprites and clears all selection state
    for visual_modifiers in [KeyModifiers::SHIFT, KeyModifiers::NONE] {
        h.core.state.block_types[0..128].fill(BlockType::Undefined);
        h.core.state.disassemble();
        h.ui_state.sprites_cursor_index = 0;

        h.press(KeyCode::Char('V'), visual_modifiers);
        assert!(h.ui_state.is_visual_mode);
        assert_eq!(h.ui_state.sprites_selection_start, Some(0));
        h.press(KeyCode::Down, KeyModifiers::NONE); // Sprite 1 in 1-col mode -> 2 sprites (128 bytes)
        h.press(KeyCode::Char('b'), KeyModifiers::NONE);

        assert!(
            h.core.state.block_types[0..128]
                .iter()
                .all(|&b| b == BlockType::DataByte),
            "'b' in SpritesView must convert 128 bytes to DataByte"
        );
        assert!(
            !h.ui_state.is_visual_mode,
            "is_visual_mode must be cleared after 'b' in SpritesView"
        );
        assert_eq!(
            h.ui_state.sprites_selection_start, None,
            "sprites_selection_start must be cleared after 'b' in SpritesView"
        );
        assert_eq!(
            h.ui_state.selection_start, None,
            "selection_start must be cleared after 'b' in SpritesView"
        );
    }

    // 5. Enter jumps to Disassembly at sprite address
    h.ui_state.sprites_cursor_index = 1; // offset 64 = $0840
    h.press(KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(h.ui_state.active_pane, ActivePane::Disassembly);
    assert_eq!(
        h.core.state.disassembly[h.ui_state.cursor_index].address,
        Addr(0x0840)
    );
}

/// Pillar 2 (`CharsetView`): Checks 8-column and 4-column grid navigation without shadowing `Alt`
/// or `Ctrl` arrows. Also checks selection, `'m'` multicolor, `'b'` conversion, and `Enter` jump.
#[test]
fn test_charset_view_shortcuts() {
    let mut h = ShortcutTestHarness::new();
    h.set_pane(ActivePane::Charset);
    h.ui_state.right_pane = RightPane::Charset8Col;
    h.ui_state.charset_cursor_index = 0;

    // 1. 8-Column & 4-Column navigation: Right/l (+1), Left/h (-1), Down/j (+8 or +4), Up/k (-8 or -4)
    h.press(KeyCode::Right, KeyModifiers::NONE);
    assert_eq!(h.ui_state.charset_cursor_index, 1);
    h.press(KeyCode::Char('l'), KeyModifiers::NONE);
    assert_eq!(h.ui_state.charset_cursor_index, 2);
    h.press(KeyCode::Left, KeyModifiers::NONE);
    assert_eq!(h.ui_state.charset_cursor_index, 1);
    h.press(KeyCode::Char('h'), KeyModifiers::NONE);
    assert_eq!(h.ui_state.charset_cursor_index, 0);

    // Regression guard: Alt+Left / Alt+Right / Ctrl+Left must NOT move charset_cursor_index!
    h.ui_state.charset_cursor_index = 2;
    h.press(KeyCode::Left, KeyModifiers::ALT);
    assert_eq!(
        h.ui_state.charset_cursor_index, 2,
        "Alt+Left must not be swallowed by CharsetView Left handler"
    );
    h.press(KeyCode::Right, KeyModifiers::ALT);
    assert_eq!(
        h.ui_state.charset_cursor_index, 2,
        "Alt+Right must not be swallowed by CharsetView Right handler"
    );
    h.press(KeyCode::Left, KeyModifiers::CONTROL);
    assert_eq!(h.ui_state.charset_cursor_index, 2);

    // 4-Column stride check
    h.ui_state.right_pane = RightPane::Charset4Col;
    h.ui_state.charset_cursor_index = 0;
    h.press(KeyCode::Down, KeyModifiers::NONE);
    assert_eq!(h.ui_state.charset_cursor_index, 4);
    h.press(KeyCode::Up, KeyModifiers::NONE);
    assert_eq!(h.ui_state.charset_cursor_index, 0);
    h.ui_state.right_pane = RightPane::Charset8Col;

    // Shift+Arrows in CharsetView
    h.press(KeyCode::Right, KeyModifiers::SHIFT);
    assert_eq!(h.ui_state.charset_selection_start, Some(0));
    assert_eq!(h.ui_state.charset_cursor_index, 1);
    h.press(KeyCode::Down, KeyModifiers::SHIFT);
    assert_eq!(h.ui_state.charset_cursor_index, 9);
    h.press(KeyCode::Up, KeyModifiers::SHIFT);
    assert_eq!(h.ui_state.charset_cursor_index, 1);
    h.press(KeyCode::Left, KeyModifiers::SHIFT);
    assert_eq!(h.ui_state.charset_cursor_index, 0);
    h.press(KeyCode::Esc, KeyModifiers::NONE);
    assert_eq!(h.ui_state.charset_selection_start, None);

    // Single-char 'V' ($0840..=$0847 = 8 bytes) & 2-char Shift+Right ($0840..=$084F = 16 bytes, not 9)
    h.ui_state.charset_cursor_index = 8;
    h.press(KeyCode::Char('V'), KeyModifiers::SHIFT);
    assert_eq!(h.ui_state.charset_selection_start, Some(8));
    assert_eq!(
        h.core.state.disassembly[h.ui_state.cursor_index].address,
        Addr(0x0840)
    );
    assert_eq!(
        h.core.state.disassembly[h
            .ui_state
            .selection_start
            .expect("single-char 'V' must set selection_start")]
        .address,
        Addr(0x0847)
    );
    h.press(KeyCode::Esc, KeyModifiers::NONE);
    h.press(KeyCode::Right, KeyModifiers::SHIFT);
    assert_eq!(h.ui_state.charset_selection_start, Some(8));
    assert_eq!(h.ui_state.charset_cursor_index, 9);
    assert_eq!(
        h.core.state.disassembly[h
            .ui_state
            .selection_start
            .expect("2-char Shift+Right must set selection_start")]
        .address,
        Addr(0x0840)
    );
    assert_eq!(
        h.core.state.disassembly[h.ui_state.cursor_index].address,
        Addr(0x084F),
        "2-char Shift+Right must span all 16 bytes ($0840..=$084F), not stop at $0848"
    );
    h.press(KeyCode::Esc, KeyModifiers::NONE);
    assert_eq!(h.ui_state.charset_selection_start, None);
    assert_eq!(h.ui_state.selection_start, None);

    // End clears non-visual Shift+Right selection. Visual mode keeps the anchor across End.
    h.ui_state.charset_cursor_index = 4;
    h.press(KeyCode::Right, KeyModifiers::SHIFT);
    assert_eq!(h.ui_state.charset_selection_start, Some(4));
    h.press(KeyCode::End, KeyModifiers::NONE);
    assert_eq!(h.ui_state.charset_selection_start, None);
    assert_eq!(h.ui_state.selection_start, None);

    h.ui_state.charset_cursor_index = 2;
    h.press(KeyCode::Char('V'), KeyModifiers::SHIFT);
    h.press(KeyCode::End, KeyModifiers::NONE);
    assert_eq!(h.ui_state.charset_selection_start, Some(2));
    h.press(KeyCode::Esc, KeyModifiers::NONE);
    assert_eq!(h.ui_state.charset_selection_start, None);
    h.ui_state.charset_cursor_index = 0;

    // 2. 'm' toggles charset_multicolor_mode
    assert!(!h.ui_state.charset_multicolor_mode);
    h.press(KeyCode::Char('m'), KeyModifiers::NONE);
    assert!(h.ui_state.charset_multicolor_mode);
    h.press(KeyCode::Char('m'), KeyModifiers::NONE);
    assert!(!h.ui_state.charset_multicolor_mode);

    // 3. Visual mode ('V' with SHIFT & NONE) + 'b' converts 8-byte chars and clears all selection state
    for visual_modifiers in [KeyModifiers::SHIFT, KeyModifiers::NONE] {
        h.core.state.block_types[0..16].fill(BlockType::Undefined);
        h.core.state.disassemble();
        h.ui_state.charset_cursor_index = 0;

        h.press(KeyCode::Char('V'), visual_modifiers);
        assert!(h.ui_state.is_visual_mode);
        assert_eq!(h.ui_state.charset_selection_start, Some(0));
        h.press(KeyCode::Right, KeyModifiers::NONE); // Char 1 -> 2 chars (16 bytes)
        h.press(KeyCode::Char('b'), KeyModifiers::NONE);

        assert!(
            h.core.state.block_types[0..16]
                .iter()
                .all(|&b| b == BlockType::DataByte),
            "'b' in CharsetView must convert 16 bytes to DataByte"
        );
        assert!(
            !h.ui_state.is_visual_mode,
            "is_visual_mode must be cleared after 'b' in CharsetView"
        );
        assert_eq!(
            h.ui_state.charset_selection_start, None,
            "charset_selection_start must be cleared after 'b' in CharsetView"
        );
        assert_eq!(
            h.ui_state.selection_start, None,
            "selection_start must be cleared after 'b' in CharsetView"
        );
    }

    // 4. Enter jumps to Disassembly at character address
    h.ui_state.charset_cursor_index = 2; // offset 16 = $0810
    h.press(KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(h.ui_state.active_pane, ActivePane::Disassembly);
    assert_eq!(
        h.core.state.disassembly[h.ui_state.cursor_index].address,
        Addr(0x0810)
    );
}

/// Pillar 2 (`BitmapView`): Checks Screen RAM bank cycling (`'s'`, `'S'`, `'x'`), `'m'` multicolor
/// toggle, `'b'` bitmap conversion, `Esc` buffer clear, and `Enter` jump to `DisassemblyView`.
#[test]
fn test_bitmap_view_shortcuts() {
    let mut h = ShortcutTestHarness::new();
    h.set_pane(ActivePane::Bitmap);
    h.ui_state.bitmap_cursor_index = 0;
    h.ui_state.bitmap_screen_ram_mode = ScreenRamMode::AfterBitmap;

    // 1. Screen RAM mode cycling: 's' (forward), 'S' (backward with SHIFT and NONE), 'x' (AfterBitmap)
    h.press(KeyCode::Char('s'), KeyModifiers::NONE);
    assert_eq!(
        h.ui_state.bitmap_screen_ram_mode,
        ScreenRamMode::BankOffset(0)
    );
    h.press(KeyCode::Char('s'), KeyModifiers::NONE);
    assert_eq!(
        h.ui_state.bitmap_screen_ram_mode,
        ScreenRamMode::BankOffset(1)
    );
    h.press(KeyCode::Char('S'), KeyModifiers::SHIFT);
    assert_eq!(
        h.ui_state.bitmap_screen_ram_mode,
        ScreenRamMode::BankOffset(0)
    );
    h.press(KeyCode::Char('S'), KeyModifiers::NONE);
    assert_eq!(
        h.ui_state.bitmap_screen_ram_mode,
        ScreenRamMode::BankOffset(15)
    );
    h.press(KeyCode::Char('x'), KeyModifiers::NONE);
    assert_eq!(
        h.ui_state.bitmap_screen_ram_mode,
        ScreenRamMode::AfterBitmap
    );

    // 2. 'm' toggles bitmap_multicolor_mode
    assert!(!h.ui_state.bitmap_multicolor_mode);
    h.press(KeyCode::Char('m'), KeyModifiers::NONE);
    assert!(h.ui_state.bitmap_multicolor_mode);
    h.press(KeyCode::Char('m'), KeyModifiers::NONE);
    assert!(!h.ui_state.bitmap_multicolor_mode);

    // 3. 'b' converts the bitmap region to BlockType::DataByte
    h.core.state.block_types[0..128].fill(BlockType::Undefined);
    h.core.state.disassemble();
    h.press(KeyCode::Char('b'), KeyModifiers::NONE);
    // For origin $0800 (2048), bitmap 0 covers $0000..=$1F3F (offsets 0..=5951 in raw_data)
    assert!(
        h.core.state.block_types[0..=5951]
            .iter()
            .all(|&b| b == BlockType::DataByte),
        "'b' in BitmapView must convert bitmap data range to DataByte"
    );

    // 4. Esc clears input_buffer
    h.ui_state.input_buffer = "7".to_string();
    h.press(KeyCode::Esc, KeyModifiers::NONE);
    assert!(h.ui_state.input_buffer.is_empty());

    // 5. Enter jumps to Disassembly at bitmap display address ($0800)
    h.press(KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(h.ui_state.active_pane, ActivePane::Disassembly);
    assert_eq!(
        h.core.state.disassembly[h.ui_state.cursor_index].address,
        Addr(0x0800)
    );

    // 6. Visual mode ('V' / 'Shift+V'), 1-slot Shift+Down clamping, and Esc clearing selection + input_buffer
    h.set_pane(ActivePane::Bitmap);
    h.ui_state.bitmap_cursor_index = 0;
    for visual_modifiers in [KeyModifiers::SHIFT, KeyModifiers::NONE] {
        h.press(KeyCode::Char('V'), visual_modifiers);
        assert!(h.ui_state.is_visual_mode);
        assert_eq!(h.ui_state.bitmap_selection_start, Some(0));
        assert_eq!(
            h.core.state.disassembly[h.ui_state.cursor_index].address,
            Addr(0x0800)
        );
        let selected_line = &h.core.state.disassembly[h
            .ui_state
            .selection_start
            .expect("bitmap visual 'V' must set selection_start")];
        assert_eq!(
            usize::from(selected_line.address.0) + selected_line.bytes.len() - 1,
            0x1F3F
        );

        h.ui_state.input_buffer = "42".to_string();
        h.press(KeyCode::Esc, KeyModifiers::NONE);
        assert!(!h.ui_state.is_visual_mode);
        assert_eq!(h.ui_state.bitmap_selection_start, None);
        assert_eq!(h.ui_state.selection_start, None);
        assert!(h.ui_state.input_buffer.is_empty());
    }
    // Pressing Shift+Down at the last slot (1 of 2 on the $0800..$2800 harness) clamps cleanly
    h.ui_state.bitmap_cursor_index = 1;
    h.press(KeyCode::Down, KeyModifiers::SHIFT);
    assert_eq!(h.ui_state.bitmap_selection_start, Some(1));
    assert_eq!(h.ui_state.bitmap_cursor_index, 1);
    h.press(KeyCode::Esc, KeyModifiers::NONE);

    // 1-column BitmapView ignores Shift+Left and Shift+Right.
    h.press(KeyCode::Right, KeyModifiers::SHIFT);
    assert_eq!(h.ui_state.bitmap_selection_start, None);
    h.press(KeyCode::Left, KeyModifiers::SHIFT);
    assert_eq!(h.ui_state.bitmap_selection_start, None);

    // 7. Multi-bitmap selection (Shift+Down / Shift+Up + 'b') on >=16KB binary at $2000
    h.core
        .state
        .load_binary(Addr(0x2000), vec![0xEA; 0x4200])
        .expect("load 16.5KB binary");
    h.core.state.block_types.fill(BlockType::Undefined);
    h.core.state.disassemble();
    h.ui_state.bitmap_cursor_index = 0;
    h.ui_state.bitmap_selection_start = None;
    h.ui_state.selection_start = None;

    h.press(KeyCode::Down, KeyModifiers::SHIFT);
    assert_eq!(h.ui_state.bitmap_selection_start, Some(0));
    assert_eq!(h.ui_state.bitmap_cursor_index, 1);
    assert_eq!(
        h.core.state.disassembly[h
            .ui_state
            .selection_start
            .expect("2-bitmap Shift+Down must set selection_start")]
        .address,
        Addr(0x2000)
    );
    assert_eq!(
        h.core.state.disassembly[h.ui_state.cursor_index].address,
        Addr(0x5F3F)
    );

    h.press(KeyCode::Up, KeyModifiers::SHIFT);
    assert_eq!(h.ui_state.bitmap_selection_start, Some(0));
    assert_eq!(h.ui_state.bitmap_cursor_index, 0);
    assert_eq!(
        h.core.state.disassembly[h
            .ui_state
            .selection_start
            .expect("shrinking back to bitmap 0 must preserve selection_start")]
        .address,
        Addr(0x3F3F)
    );

    // Extend back to 2 bitmaps and convert via 'b' (spans 192B inter-bitmap gap, leaves tail untouched)
    h.press(KeyCode::Down, KeyModifiers::SHIFT);
    h.press(KeyCode::Char('b'), KeyModifiers::NONE);
    assert!(
        h.core.state.block_types[0..0x3F40]
            .iter()
            .all(|&b| b == BlockType::DataByte),
        "'b' over 2 bitmaps must convert $2000..=$5F3F (0..0x3F40) to DataByte"
    );
    assert!(
        h.core.state.block_types[0x3F40..0x4200]
            .iter()
            .all(|&b| b == BlockType::Undefined),
        "trailing 192B tail after bitmap 1 must remain Undefined"
    );
    assert_eq!(h.ui_state.bitmap_selection_start, None);
    assert_eq!(h.ui_state.selection_start, None);
}

/// Checks `Tab` round-trips, `Edit` menu block conversions, and `sync_*_view == false`
/// isolation across all companion memory panes.
#[test]
fn test_companion_panes_tab_roundtrip_and_edit_menu_parity() {
    use crate::ui::statusbar::StatusBar;
    use crate::ui::widget::Widget;
    use ratatui::layout::Rect;

    let (tx, _rx) = mpsc::channel();
    let render_status = |core: &Core, ui_state: &mut UIState| -> String {
        let backend = TestBackend::new(180, 1);
        let mut terminal = Terminal::new(backend).expect("create 180x1 status bar terminal");
        let bar = StatusBar;
        terminal
            .draw(|f| bar.render(f, Rect::new(0, 0, 180, 1), &core.state, ui_state))
            .expect("draw status bar frame");
        (0..180)
            .map(|x| {
                terminal
                    .backend()
                    .buffer()
                    .cell((x, 0))
                    .map_or("", |cell| cell.symbol())
            })
            .collect()
    };

    // 1. Tier 1 single-item Tab round-trip + Tier 2 1-item 'V' + Tab + 'c' (Code) in SpritesView
    {
        let mut harness = ShortcutTestHarness::new();
        harness.core.state.system_config.sync_sprites_view = true;
        harness.set_pane(ActivePane::Sprites);
        harness.ui_state.right_pane = RightPane::Sprites2Col;
        harness.ui_state.sprites_cursor_index = 0;

        // Tier 1 passive move to Sprite 1 ($0840..=$087F, Undefined) -> Tab -> Tab back
        harness.press(KeyCode::Right, KeyModifiers::NONE);
        assert_eq!(harness.ui_state.sprites_cursor_index, 1);
        assert_eq!(harness.ui_state.sprites_selection_start, None);
        assert_eq!(harness.ui_state.selection_start, None);
        assert_eq!(
            harness.core.state.disassembly[harness.ui_state.cursor_index].address,
            Addr(0x0840)
        );
        harness.press(KeyCode::Tab, KeyModifiers::NONE);
        assert_eq!(harness.ui_state.active_pane, ActivePane::Disassembly);
        assert_eq!(harness.ui_state.selection_start, None);
        assert_eq!(
            harness.core.state.disassembly[harness.ui_state.cursor_index].address,
            Addr(0x0840)
        );
        harness.press(KeyCode::Tab, KeyModifiers::NONE);
        assert_eq!(harness.ui_state.active_pane, ActivePane::Sprites);
        assert_eq!(harness.ui_state.sprites_cursor_index, 1);
        assert_eq!(harness.ui_state.sprites_selection_start, None);

        // Tier 2 'V' on Sprite 1 -> Tab -> 'c' converts all 64 bytes ($0840..=$087F) to Code
        harness.press(KeyCode::Char('V'), KeyModifiers::SHIFT);
        assert_eq!(harness.ui_state.sprites_selection_start, Some(1));
        assert_eq!(
            harness.core.state.disassembly[harness.ui_state.cursor_index].address,
            Addr(0x0840)
        );
        assert_eq!(
            harness.core.state.disassembly[harness
                .ui_state
                .selection_start
                .expect("Tier 2 'V' on Sprite 1 must set selection_start")]
            .address,
            Addr(0x087F)
        );
        harness.press(KeyCode::Tab, KeyModifiers::NONE);
        assert_eq!(harness.ui_state.active_pane, ActivePane::Disassembly);
        assert_eq!(
            harness.core.state.disassembly[harness.ui_state.cursor_index].address,
            Addr(0x0840)
        );
        assert_eq!(
            harness.core.state.disassembly[harness
                .ui_state
                .selection_start
                .expect("Tab into Disassembly must preserve sprite selection_start")]
            .address,
            Addr(0x087F)
        );
        harness.press(KeyCode::Char('c'), KeyModifiers::NONE);
        assert!(
            harness.core.state.block_types[64..128]
                .iter()
                .all(|&b| b == BlockType::Code),
            "Tab + 'c' from 1-sprite 'V' selection must convert all 64 bytes ($0840..=$087F) to Code"
        );
        assert!(!harness.ui_state.core.has_any_selection());
    }

    // 2. Forward & backward 2-item Tab round-trips in SpritesView and CharsetView
    {
        let mut harness = ShortcutTestHarness::new();
        harness.core.state.system_config.sync_sprites_view = true;
        harness.core.state.system_config.sync_charset_view = true;

        // Sprites backward: Sprite 2 ($0880) + Shift+Left -> Sprite 1 ($0840)
        harness.set_pane(ActivePane::Sprites);
        harness.ui_state.right_pane = RightPane::Sprites2Col;
        harness.ui_state.sprites_cursor_index = 2;
        harness.press(KeyCode::Left, KeyModifiers::SHIFT);
        assert_eq!(harness.ui_state.sprites_selection_start, Some(2));
        assert_eq!(harness.ui_state.sprites_cursor_index, 1);
        assert_eq!(
            harness.core.state.disassembly[harness.ui_state.cursor_index].address,
            Addr(0x0840)
        );
        let selected_line = &harness.core.state.disassembly[harness
            .ui_state
            .selection_start
            .expect("backward Shift+Left must set selection_start")];
        assert_eq!(
            usize::from(selected_line.address.0) + selected_line.bytes.len() - 1,
            0x08BF
        );

        harness.press(KeyCode::Tab, KeyModifiers::NONE);
        assert_eq!(harness.ui_state.active_pane, ActivePane::Disassembly);
        assert_eq!(harness.ui_state.sprites_selection_start, Some(2));
        assert_eq!(harness.ui_state.sprites_cursor_index, 1);
        harness.press(KeyCode::Tab, KeyModifiers::NONE);
        assert_eq!(harness.ui_state.active_pane, ActivePane::Sprites);
        assert_eq!(harness.ui_state.sprites_selection_start, Some(2));
        assert_eq!(harness.ui_state.sprites_cursor_index, 1);

        // Sprites forward: Sprite 1 -> Sprite 2
        harness.press(KeyCode::Esc, KeyModifiers::NONE);
        harness.press(KeyCode::Right, KeyModifiers::SHIFT);
        assert_eq!(harness.ui_state.sprites_selection_start, Some(1));
        assert_eq!(harness.ui_state.sprites_cursor_index, 2);
        harness.press(KeyCode::Tab, KeyModifiers::NONE);
        assert_eq!(harness.ui_state.sprites_selection_start, Some(1));
        assert_eq!(harness.ui_state.sprites_cursor_index, 2);
        harness.press(KeyCode::Tab, KeyModifiers::NONE);
        assert_eq!(harness.ui_state.sprites_selection_start, Some(1));
        assert_eq!(harness.ui_state.sprites_cursor_index, 2);

        // Charset backward: Char 9 ($0848) + Shift+Left -> Char 8 ($0840)
        harness.set_pane(ActivePane::Charset);
        harness.ui_state.right_pane = RightPane::Charset8Col;
        harness.ui_state.charset_cursor_index = 9;
        harness.press(KeyCode::Left, KeyModifiers::SHIFT);
        assert_eq!(harness.ui_state.charset_selection_start, Some(9));
        assert_eq!(harness.ui_state.charset_cursor_index, 8);
        harness.press(KeyCode::Tab, KeyModifiers::NONE);
        assert_eq!(harness.ui_state.active_pane, ActivePane::Disassembly);
        assert_eq!(harness.ui_state.charset_selection_start, Some(9));
        assert_eq!(harness.ui_state.charset_cursor_index, 8);
        harness.press(KeyCode::Tab, KeyModifiers::NONE);
        assert_eq!(harness.ui_state.active_pane, ActivePane::Charset);
        assert_eq!(harness.ui_state.charset_selection_start, Some(9));
        assert_eq!(harness.ui_state.charset_cursor_index, 8);
    }

    // 3. Multi-bitmap Shift+Down + Tab round-trip + 'b' over 2 bitmaps ($2000..=$5F3F)
    {
        let mut harness = ShortcutTestHarness::new();
        harness
            .core
            .state
            .load_binary(Addr(0x2000), vec![0xEA; 0x4200])
            .expect("load 16.5KB binary");
        harness.core.state.block_types.fill(BlockType::Undefined);
        harness.core.state.system_config.sync_bitmap_view = true;
        harness.core.state.disassemble();

        harness.set_pane(ActivePane::Bitmap);
        harness.ui_state.bitmap_cursor_index = 0;
        harness.press(KeyCode::Down, KeyModifiers::SHIFT);
        assert_eq!(harness.ui_state.bitmap_selection_start, Some(0));
        assert_eq!(harness.ui_state.bitmap_cursor_index, 1);
        assert_eq!(
            harness.core.state.disassembly[harness
                .ui_state
                .selection_start
                .expect("multi-bitmap Shift+Down must set selection_start")]
            .address,
            Addr(0x2000)
        );
        assert_eq!(
            harness.core.state.disassembly[harness.ui_state.cursor_index].address,
            Addr(0x5F3F)
        );

        harness.press(KeyCode::Tab, KeyModifiers::NONE);
        assert_eq!(harness.ui_state.active_pane, ActivePane::Disassembly);
        assert_eq!(harness.ui_state.bitmap_selection_start, Some(0));
        assert_eq!(harness.ui_state.bitmap_cursor_index, 1);
        harness.press(KeyCode::Tab, KeyModifiers::NONE);
        assert_eq!(harness.ui_state.active_pane, ActivePane::Bitmap);
        assert_eq!(harness.ui_state.bitmap_selection_start, Some(0));
        assert_eq!(harness.ui_state.bitmap_cursor_index, 1);

        harness.press(KeyCode::Char('b'), KeyModifiers::NONE);
        assert!(
            harness.core.state.block_types[0..0x3F40]
                .iter()
                .all(|&b| b == BlockType::DataByte)
        );
        assert!(
            harness.core.state.block_types[0x3F40..0x4200]
                .iter()
                .all(|&b| b == BlockType::Undefined)
        );
    }

    // 4. Sub-instruction HexDumpView Tab round-trip with TestBackend frame render
    {
        let mut harness = ShortcutTestHarness::new();
        harness.core.state.system_config.sync_hex_dump = true;
        harness.ui_state.dismiss_logo = true;
        harness.set_pane(ActivePane::HexDump);
        harness.ui_state.right_pane = RightPane::HexDump16;
        harness.ui_state.hex_cursor_index = 0;
        harness.ui_state.hex_col_cursor = 4; // $0804 inside 3-byte JSR $0810 ($0804..=$0806)

        harness.press(KeyCode::Right, KeyModifiers::SHIFT);
        assert_eq!(harness.ui_state.hex_selection_start, Some(0));
        assert_eq!(harness.ui_state.hex_selection_start_col, 4);
        assert_eq!(harness.ui_state.hex_cursor_index, 0);
        assert_eq!(harness.ui_state.hex_col_cursor, 5);

        harness.press(KeyCode::Tab, KeyModifiers::NONE);
        assert_eq!(harness.ui_state.active_pane, ActivePane::Disassembly);

        let backend = TestBackend::new(140, 30);
        let mut terminal = Terminal::new(backend).expect("create 140x30 terminal");
        terminal
            .draw(|f| ui::ui(f, &harness.core.state, &mut harness.ui_state))
            .expect("draw full TUI frame across HexDump Tab");
        assert_eq!(harness.ui_state.hex_selection_start, Some(0));
        assert_eq!(harness.ui_state.hex_selection_start_col, 4);
        assert_eq!(harness.ui_state.hex_cursor_index, 0);
        assert_eq!(harness.ui_state.hex_col_cursor, 5);

        harness.press(KeyCode::Tab, KeyModifiers::NONE);
        assert_eq!(harness.ui_state.active_pane, ActivePane::HexDump);
        assert_eq!(harness.ui_state.hex_selection_start, Some(0));
        assert_eq!(harness.ui_state.hex_selection_start_col, 4);
        assert_eq!(harness.ui_state.hex_cursor_index, 0);
        assert_eq!(harness.ui_state.hex_col_cursor, 5);
    }

    // 5. Edit -> Byte / Code / LoHiAddress / Scope menu parity via handle_menu_action
    {
        let mut harness = ShortcutTestHarness::new();
        harness.core.state.block_types[64..192].fill(BlockType::Undefined);
        harness.core.state.disassemble();

        // 5a. Sprites Tier 1 passive -> Byte, then Tier 2 explicit -> Code, then Tier 2 -> Scope
        harness.set_pane(ActivePane::Sprites);
        harness.ui_state.right_pane = RightPane::Sprites2Col;
        harness.ui_state.sprites_cursor_index = 1; // $0840..=$087F (64..128)
        menu::handle_menu_action(
            &mut harness.core,
            &mut harness.ui_state,
            AppAction::Byte,
            &tx,
        );
        assert!(
            harness.core.state.block_types[64..128]
                .iter()
                .all(|&b| b == BlockType::DataByte)
        );

        harness.ui_state.sprites_cursor_index = 1;
        harness.press(KeyCode::Right, KeyModifiers::SHIFT); // 1..=2 (64..192)
        menu::handle_menu_action(
            &mut harness.core,
            &mut harness.ui_state,
            AppAction::Code,
            &tx,
        );
        assert!(
            harness.core.state.block_types[64..192]
                .iter()
                .all(|&b| b == BlockType::Code)
        );
        assert!(!harness.ui_state.core.has_any_selection());

        harness.ui_state.sprites_cursor_index = 1;
        harness.press(KeyCode::Char('V'), KeyModifiers::SHIFT);
        menu::handle_menu_action(
            &mut harness.core,
            &mut harness.ui_state,
            AppAction::Scope,
            &tx,
        );
        assert_eq!(
            harness
                .core
                .state
                .annotations
                .get(Location::Offset(0x40))
                .and_then(|entry| entry.scope),
            Some(0x7F)
        );
        assert!(!harness.ui_state.core.has_any_selection());

        // 5b. Charset Tier 1 passive -> Byte, Tier 2 explicit -> SetLoHiAddress
        harness.set_pane(ActivePane::Charset);
        harness.ui_state.charset_cursor_index = 24; // offset 192..200 (8 bytes)
        menu::handle_menu_action(
            &mut harness.core,
            &mut harness.ui_state,
            AppAction::Byte,
            &tx,
        );
        assert!(
            harness.core.state.block_types[192..200]
                .iter()
                .all(|&b| b == BlockType::DataByte)
        );
        harness.press(KeyCode::Right, KeyModifiers::SHIFT); // 24..=25 (192..208)
        menu::handle_menu_action(
            &mut harness.core,
            &mut harness.ui_state,
            AppAction::SetLoHiAddress,
            &tx,
        );
        assert!(
            harness.core.state.block_types[192..208]
                .iter()
                .all(|&b| b == BlockType::LoHiAddress)
        );
        assert!(!harness.ui_state.core.has_any_selection());

        // 5c. Bitmap Tier 1 passive -> Code, Tier 2 explicit -> Byte (on 16.5KB binary at $2000)
        harness
            .core
            .state
            .load_binary(Addr(0x2000), vec![0xEA; 0x4200])
            .expect("load 16.5KB binary");
        harness.core.state.block_types.fill(BlockType::Undefined);
        harness.core.state.disassemble();
        harness.set_pane(ActivePane::Bitmap);
        harness.ui_state.bitmap_cursor_index = 0;
        menu::handle_menu_action(
            &mut harness.core,
            &mut harness.ui_state,
            AppAction::Code,
            &tx,
        );
        assert!(
            harness.core.state.block_types[0..8000]
                .iter()
                .all(|&b| b == BlockType::Code)
        );
        harness.press(KeyCode::Down, KeyModifiers::SHIFT); // bitmaps 0..=1 -> 0..0x3F40
        menu::handle_menu_action(
            &mut harness.core,
            &mut harness.ui_state,
            AppAction::Byte,
            &tx,
        );
        assert!(
            harness.core.state.block_types[0..0x3F40]
                .iter()
                .all(|&b| b == BlockType::DataByte)
        );
        assert!(!harness.ui_state.core.has_any_selection());

        // 5d. HexDump Tier 2 even SetLoHiAddress succeeds and odd SetLoHiAddress preserves anchors
        harness.set_pane(ActivePane::HexDump);
        harness.ui_state.right_pane = RightPane::HexDump16;
        harness.ui_state.hex_cursor_index = 0;
        harness.ui_state.hex_col_cursor = 0;
        harness.ui_state.hex_selection_start = Some(0);
        harness.ui_state.hex_selection_start_col = 3; // 4 bytes (0..=3)
        menu::handle_menu_action(
            &mut harness.core,
            &mut harness.ui_state,
            AppAction::SetLoHiAddress,
            &tx,
        );
        assert!(
            harness.core.state.block_types[0..4]
                .iter()
                .all(|&b| b == BlockType::LoHiAddress)
        );
        assert_eq!(harness.ui_state.hex_selection_start, None);
        assert_eq!(harness.ui_state.hex_selection_start_col, 0);

        // Odd 3-byte selection (cols 4..=6) must fail cleanly without clearing selection
        harness.ui_state.hex_cursor_index = 0;
        harness.ui_state.hex_col_cursor = 6;
        harness.ui_state.hex_selection_start = Some(0);
        harness.ui_state.hex_selection_start_col = 4;
        menu::handle_menu_action(
            &mut harness.core,
            &mut harness.ui_state,
            AppAction::SetLoHiAddress,
            &tx,
        );
        assert_eq!(harness.ui_state.hex_selection_start, Some(0));
        assert_eq!(harness.ui_state.hex_selection_start_col, 4);
        assert_eq!(
            harness.ui_state.status_bar.message,
            "Address/Word block requires even number of bytes"
        );
    }

    // 6. sync_*_view == false Tab isolation across Sprites, Charset, Bitmap, and HexDump
    {
        let mut harness = ShortcutTestHarness::new();
        harness.core.state.system_config.sync_sprites_view = false;
        harness.core.state.system_config.sync_charset_view = false;
        harness.core.state.system_config.sync_bitmap_view = false;
        harness.core.state.system_config.sync_hex_dump = false;

        let line0 = harness.line_index_for_addr(Addr(0x0800));
        let line2 = line0 + 2;

        for (right_pane, expected_active) in [
            (RightPane::Sprites2Col, ActivePane::Sprites),
            (RightPane::Charset8Col, ActivePane::Charset),
            (RightPane::Bitmap, ActivePane::Bitmap),
            (RightPane::HexDump16, ActivePane::HexDump),
        ] {
            harness.set_pane(ActivePane::Disassembly);
            harness.ui_state.right_pane = right_pane;
            harness.ui_state.selection_start = Some(line0);
            harness.ui_state.cursor_index = line2;
            harness.ui_state.sprites_cursor_index = 3;
            harness.ui_state.charset_cursor_index = 5;
            harness.ui_state.bitmap_cursor_index = 0;
            harness.ui_state.hex_cursor_index = 2;
            harness.ui_state.hex_col_cursor = 7;

            // Tab into companion pane
            harness.press(KeyCode::Tab, KeyModifiers::NONE);
            assert_eq!(harness.ui_state.active_pane, expected_active);
            let status_row = render_status(&harness.core, &mut harness.ui_state);
            assert!(
                !status_row.contains("Selected:"),
                "StatusBar must not leak Disassembly selection count into {expected_active:?}: {status_row}"
            );
            assert_eq!(harness.ui_state.selection_start, Some(line0));
            assert_eq!(harness.ui_state.cursor_index, line2);

            // Tab back to DisassemblyView: exact 3-line selection intact, companion cursors untouched
            harness.press(KeyCode::Tab, KeyModifiers::NONE);
            assert_eq!(harness.ui_state.active_pane, ActivePane::Disassembly);
            assert_eq!(harness.ui_state.selection_start, Some(line0));
            assert_eq!(harness.ui_state.cursor_index, line2);
            assert_eq!(harness.ui_state.sprites_cursor_index, 3);
            assert_eq!(harness.ui_state.charset_cursor_index, 5);
            assert_eq!(harness.ui_state.bitmap_cursor_index, 0);
            assert_eq!(harness.ui_state.hex_cursor_index, 2);
            assert_eq!(harness.ui_state.hex_col_cursor, 7);
        }
    }

    // 7. Disassembly -> Tab -> HexDump selection preservation & closed-pane Alt+3 mirroring
    {
        // 7a. Selection created in Disassembly ($0800..=$0806) survives Tab + render + 'b' in HexDump.
        let mut harness = ShortcutTestHarness::new();
        harness.core.state.system_config.sync_hex_dump = true;
        harness.ui_state.dismiss_logo = true;
        harness.set_pane(ActivePane::Disassembly);
        harness.ui_state.right_pane = RightPane::HexDump16;

        let line_0800 = harness.line_index_for_addr(Addr(0x0800));
        harness.ui_state.cursor_index = line_0800;
        harness.press(KeyCode::Down, KeyModifiers::SHIFT); // $0802
        harness.press(KeyCode::Down, KeyModifiers::SHIFT); // $0804..=$0806
        assert_eq!(harness.ui_state.selection_start, Some(line_0800));
        assert_eq!(harness.ui_state.hex_selection_start, Some(0));
        assert_eq!(harness.ui_state.hex_selection_start_col, 0);
        assert_eq!(harness.ui_state.hex_cursor_index, 0);
        assert_eq!(harness.ui_state.hex_col_cursor, 6);

        harness.press(KeyCode::Tab, KeyModifiers::NONE);
        assert_eq!(harness.ui_state.active_pane, ActivePane::HexDump);

        let backend = TestBackend::new(140, 30);
        let mut terminal = Terminal::new(backend).expect("create 140x30 terminal");
        terminal
            .draw(|f| ui::ui(f, &harness.core.state, &mut harness.ui_state))
            .expect("draw frame after Tab from Disassembly into HexDump");
        assert_eq!(harness.ui_state.selection_start, Some(line_0800));
        assert_eq!(harness.ui_state.hex_selection_start, Some(0));
        assert_eq!(harness.ui_state.hex_selection_start_col, 0);
        assert_eq!(harness.ui_state.hex_cursor_index, 0);
        assert_eq!(harness.ui_state.hex_col_cursor, 6);

        harness.press(KeyCode::Char('b'), KeyModifiers::NONE);
        assert!(
            harness.core.state.block_types[0..7]
                .iter()
                .all(|&block_type| block_type == BlockType::DataByte),
            "'b' in HexDump after Tab must convert all 7 selected bytes ($0800..=$0806)"
        );
        assert_eq!(harness.core.state.block_types[7], BlockType::Code);
        assert!(!harness.ui_state.core.has_any_selection());
    }

    {
        // 7b. Select sprites 1..=2 ($0840..=$08BF) in Disassembly with the right pane hidden.
        // Opening Sprites via Alt+3 mirrors sprites 1..=2 and converts all 128 bytes on 'b'.
        let mut harness = ShortcutTestHarness::new();
        harness.core.state.block_types[64..192].fill(BlockType::Code);
        harness.core.state.system_config.sync_sprites_view = true;
        harness.core.state.disassemble();
        harness.set_pane(ActivePane::Disassembly);
        harness.ui_state.right_pane = RightPane::None;

        let line_0840 = harness
            .core
            .state
            .line_index_containing_address(Addr(0x0840))
            .expect("line at $0840");
        let line_08bf = harness
            .core
            .state
            .line_index_containing_address(Addr(0x08BF))
            .expect("line at $08BF");
        harness.ui_state.selection_start = Some(line_0840);
        harness.ui_state.cursor_index = line_08bf;

        harness.press(KeyCode::Char('3'), KeyModifiers::ALT);
        assert_eq!(harness.ui_state.active_pane, ActivePane::Sprites);
        assert_eq!(harness.ui_state.sprites_selection_start, Some(1));
        assert_eq!(harness.ui_state.sprites_cursor_index, 2);

        harness.press(KeyCode::Char('b'), KeyModifiers::NONE);
        assert!(
            harness.core.state.block_types[64..192]
                .iter()
                .all(|&block_type| block_type == BlockType::DataByte),
            "'b' after Alt+3 must convert all 128 bytes across sprites 1..=2"
        );
        assert!(!harness.ui_state.core.has_any_selection());
    }
}

/// Pillar 2 (`BlocksView` and `DebuggerView`): Checks `Ctrl+k` block collapse and `Enter` jump in
/// `BlocksView`. Also checks `'m'` memory dump dialog in `DebuggerView` without hijacking `Ctrl+m`
/// or `Alt+m`.
#[test]
fn test_blocks_and_debugger_view_shortcuts() {
    let mut h = ShortcutTestHarness::new();

    // 1. BlocksView: Down/j, Up/k, Ctrl+k (collapses block at blocks_selected_index, NOT cursor_index!), Enter
    h.set_pane(ActivePane::Blocks);
    h.ui_state.cursor_index = h.line_index_for_addr(Addr(0x0800)); // Disassembly cursor stays on block 0 ($0800..$083F)
    h.ui_state.blocks_list_state.select(Some(0));

    // Move down to block index 2 ($0880..$08BF DataByte block)
    h.press(KeyCode::Down, KeyModifiers::NONE);
    assert_eq!(h.ui_state.blocks_list_state.selected(), Some(1));
    h.press(KeyCode::Char('j'), KeyModifiers::NONE);
    assert_eq!(h.ui_state.blocks_list_state.selected(), Some(2));

    let items = h.core.state.blocks_view_items();
    let BlockItem::Block { start, end, .. } = items[2] else {
        panic!("Expected BlockItem::Block at index 2");
    };
    let expected_range = (
        start.offset_from(h.core.state.origin()),
        end.offset_from(h.core.state.origin()),
    );

    // Press Ctrl+k in BlocksView: must collapse block 2 (even though cursor_index is at block 0!)
    h.press(KeyCode::Char('k'), KeyModifiers::CONTROL);
    assert!(
        h.core.state.collapsed_blocks.contains(&expected_range),
        "Ctrl+k in BlocksView must collapse the selected block {expected_range:?}, got {:?}",
        h.core.state.collapsed_blocks
    );

    // Press Ctrl+k again to expand
    h.press(KeyCode::Char('k'), KeyModifiers::CONTROL);
    assert!(
        !h.core.state.collapsed_blocks.contains(&expected_range),
        "Second Ctrl+k in BlocksView must expand the block"
    );

    // Enter in BlocksView jumps to the selected block in Disassembly
    h.press(KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(h.ui_state.active_pane, ActivePane::Disassembly);
    assert_eq!(
        h.core.state.disassembly[h.ui_state.cursor_index].address,
        start
    );

    // 2. DebuggerView: `m` opens PromptDialog (PromptMode::MemoryDumpAddress), while Ctrl+m, Alt+m, and Alt+Enter do not.
    h.set_pane(ActivePane::Debugger);
    h.press(KeyCode::Char('m'), KeyModifiers::CONTROL);
    assert!(
        h.ui_state.active_dialog.is_none(),
        "Ctrl+m in DebuggerView must not trigger ViceMemoryDumpDialog"
    );
    h.press(KeyCode::Char('m'), KeyModifiers::ALT);
    assert!(
        h.ui_state.active_dialog.is_none(),
        "Alt+m in DebuggerView must not trigger ViceMemoryDumpDialog"
    );
    h.press(KeyCode::Enter, KeyModifiers::ALT);
    assert!(
        h.ui_state.active_dialog.is_none(),
        "Alt+Enter in DebuggerView must be ignored"
    );

    h.press(KeyCode::Char('m'), KeyModifiers::NONE);
    let title = h
        .active_dialog_title()
        .expect("'m' in DebuggerView must open MemoryDumpAddressDialog");
    assert!(title.contains("Memory Dump Address"));
    h.dismiss_dialog();
}

/// Pillar 2 (`Menu` and Modal Dialogs): Checks menu bar navigation (`F10`, arrows, `Enter`, `Esc`)
/// and `ShortcutsDialog` scrolling. Also checks `UIState::dialog_queue` promotion when
/// `SearchDialog` closes via `AppAction::FindNext`.
#[test]
fn test_menu_and_dialog_navigation() {
    let mut h = ShortcutTestHarness::new();

    // 1. Menu Bar keyboard navigation: F10, Right, Left, Down, Up, Enter, Esc
    h.press(KeyCode::F(10), KeyModifiers::NONE);
    assert!(h.ui_state.menu.active);
    assert_eq!(h.ui_state.menu.selected_category, 0); // File

    h.press(KeyCode::Right, KeyModifiers::NONE);
    assert_eq!(h.ui_state.menu.selected_category, 1); // Edit
    h.press(KeyCode::Left, KeyModifiers::NONE);
    assert_eq!(h.ui_state.menu.selected_category, 0); // File
    // Left at 0 wraps to last category (6: Help)
    h.press(KeyCode::Left, KeyModifiers::NONE);
    assert_eq!(h.ui_state.menu.selected_category, 6); // Help
    assert_eq!(h.ui_state.menu.selected_item, Some(0)); // "Keyboard Shortcuts"

    // Down in Help menu skips separator at index 1 and lands on index 2 ("Documentation")
    h.press(KeyCode::Down, KeyModifiers::NONE);
    assert_eq!(h.ui_state.menu.selected_item, Some(2));
    h.press(KeyCode::Down, KeyModifiers::NONE);
    assert_eq!(h.ui_state.menu.selected_item, Some(3)); // "Examples"
    // Down again skips separator at index 4 and lands on index 5 ("About")
    h.press(KeyCode::Down, KeyModifiers::NONE);
    assert_eq!(h.ui_state.menu.selected_item, Some(5));

    // Enter on "About" closes menu and opens AboutDialog
    h.press(KeyCode::Enter, KeyModifiers::NONE);
    assert!(!h.ui_state.menu.active);
    let title = h
        .active_dialog_title()
        .expect("Enter on About menu item must open AboutDialog");
    assert!(title.contains("About"));
    h.dismiss_dialog();

    // Open Help -> Keyboard Shortcuts directly with Alt+h, and press Enter
    h.press(KeyCode::Char('h'), KeyModifiers::ALT);
    assert!(h.ui_state.menu.active);
    assert_eq!(h.ui_state.menu.selected_category, 6);
    assert_eq!(h.ui_state.menu.selected_item, Some(0));
    h.press(KeyCode::Enter, KeyModifiers::NONE);
    assert!(!h.ui_state.menu.active);
    let title = h
        .active_dialog_title()
        .expect("Help -> Keyboard Shortcuts must open ShortcutsDialog");
    assert!(title.contains("Keyboard Shortcuts"));

    // 2. ShortcutsDialog navigation: Down/j, Up/k, PageDown/Ctrl+d, PageUp/Ctrl+u, End, Home, Esc
    h.press(KeyCode::Down, KeyModifiers::NONE);
    h.press(KeyCode::Char('j'), KeyModifiers::NONE);
    h.press(KeyCode::Up, KeyModifiers::NONE);
    h.press(KeyCode::Char('k'), KeyModifiers::NONE);
    h.press(KeyCode::PageDown, KeyModifiers::NONE);
    h.press(KeyCode::PageUp, KeyModifiers::NONE);
    h.press(KeyCode::Char('d'), KeyModifiers::CONTROL);
    h.press(KeyCode::Char('u'), KeyModifiers::CONTROL);
    h.press(KeyCode::End, KeyModifiers::NONE);
    h.press(KeyCode::Home, KeyModifiers::NONE);
    assert!(h.ui_state.active_dialog.is_some());
    h.press(KeyCode::Esc, KeyModifiers::NONE);
    assert!(h.ui_state.active_dialog.is_none());

    // Open menu and close with Esc
    h.press(KeyCode::F(10), KeyModifiers::NONE);
    assert!(h.ui_state.menu.active);
    h.press(KeyCode::Esc, KeyModifiers::NONE);
    assert!(!h.ui_state.menu.active);
    assert_eq!(h.ui_state.menu.selected_item, None);

    // 3. Dialog Queue Advancement when SearchDialog returns AppAction::FindNext on Enter
    h.ui_state.cursor_index = h.line_index_for_addr(Addr(0x0800));
    h.press(KeyCode::Char('f'), KeyModifiers::CONTROL);
    assert!(h.ui_state.active_dialog.is_some());
    // Push a second dialog (ShortcutsDialog) onto dialog_queue
    h.ui_state
        .dialog_queue
        .push(Box::new(ShortcutsDialog::new()));

    // Type "99" and press Enter in SearchDialog
    for _ in 0..8 {
        h.press(KeyCode::Backspace, KeyModifiers::NONE);
    }
    h.press(KeyCode::Char('9'), KeyModifiers::NONE);
    h.press(KeyCode::Char('9'), KeyModifiers::NONE);
    h.press(KeyCode::Enter, KeyModifiers::NONE);

    // Search must have executed AND the queued ShortcutsDialog must now be promoted to active_dialog!
    assert_eq!(
        h.core.state.disassembly[h.ui_state.cursor_index].address,
        Addr(0x0810),
        "SearchDialog Enter must execute FindNext"
    );
    assert!(
        h.ui_state.dialog_queue.is_empty(),
        "dialog_queue must be drained into active_dialog when FindNext closes SearchDialog"
    );
    let promoted_title = h
        .active_dialog_title()
        .expect("Queued ShortcutsDialog must be promoted to active_dialog");
    assert!(
        promoted_title.contains("Keyboard Shortcuts"),
        "Expected promoted ShortcutsDialog, got {promoted_title}"
    );
    h.dismiss_dialog();
}

// =============================================================================
// PILLAR 3: 4-Layer Canonical Shortcut Synchronization Contract
// =============================================================================

/// Normalizes a shortcut token into a lowercase form for cross-layer comparison.
fn normalize_shortcut_token(raw: &str) -> String {
    let outer_trimmed = raw.trim();
    // Guard literal `"+"` before stripping `++...++` delimiters so bare `"+"` stays intact.
    if outer_trimmed == "+" {
        return "+".to_string();
    }
    let unwrapped = outer_trimmed
        .strip_prefix("++")
        .and_then(|s| s.strip_suffix("++"))
        .unwrap_or(outer_trimmed);
    let trimmed = unwrapped.trim().to_lowercase();
    match trimmed.as_str() {
        "plus" => "+".to_string(),
        "minus" => "-".to_string(),
        "comma" => ",".to_string(),
        "period" => ".".to_string(),
        "less-than" => "<".to_string(),
        "greater-than" => ">".to_string(),
        "open-bracket" => "[".to_string(),
        "close-bracket" => "]".to_string(),
        "question-mark" => "?".to_string(),
        "semicolon" => ";".to_string(),
        "colon" => ":".to_string(),
        "pipe" => "|".to_string(),
        "slash" => "/".to_string(),
        "page-up" => "pageup".to_string(),
        "page-down" => "pagedown".to_string(),
        "arrow-up" => "up".to_string(),
        "arrow-down" => "down".to_string(),
        "arrow-left" => "left".to_string(),
        "arrow-right" => "right".to_string(),
        "escape" => "esc".to_string(),
        "ctrl+comma" => "ctrl+,".to_string(),
        other => other.to_string(),
    }
}

/// Extracts all `++...++` shortcut tokens from `docs/keyboard_shortcuts.md`.
fn parse_markdown_shortcut_tokens(doc: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    for line in doc.lines() {
        let mut rest = line;
        while let Some(start) = rest.find("++") {
            let after_start = &rest[start + 2..];
            if let Some(end) = after_start.find("++") {
                let token = &after_start[..end];
                tokens.push(normalize_shortcut_token(token));
                rest = &after_start[end + 2..];
            } else {
                break;
            }
        }
    }
    tokens
}

/// Splits a `ShortcutsDialog` key label (e.g. `"Alt+o (Ctrl+Shift+o)"`, `"Up/Down/j/k"`,
/// `"Alt+Up / Alt+Down"`, `"i / I"`) into normalized individual shortcut tokens.
fn expand_dialog_shortcut_keys(key_label: &str) -> Vec<String> {
    if key_label == "/" {
        return vec!["/".to_string()];
    }
    if key_label == "[Number] Shift+g" {
        return vec!["shift+g".to_string()];
    }
    if key_label == "Shift+Arrows" {
        return vec![
            "shift+up".to_string(),
            "shift+down".to_string(),
            "shift+left".to_string(),
            "shift+right".to_string(),
        ];
    }
    if key_label == "i / I" {
        return vec!["i".to_string(), "shift+i".to_string()];
    }
    if key_label == "n / N" {
        return vec!["n".to_string(), "shift+n".to_string()];
    }
    if key_label == "m / M" {
        return vec!["m".to_string(), "shift+m".to_string()];
    }
    if key_label == "s / S" {
        return vec!["s".to_string(), "shift+s".to_string()];
    }

    let cleaned = key_label.replace(['(', ')'], " ");
    cleaned
        .split(['/', ' '])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(normalize_shortcut_token)
        .collect()
}

/// Checks that `MkDocs` `++...++` stripping preserves literal `"+"` and maps `"++plus++"` and
/// `"++minus++"` cleanly.
#[test]
fn test_normalize_and_expand_plus_minus_shortcut_tokens() {
    assert_eq!(normalize_shortcut_token("+"), "+");
    assert_eq!(normalize_shortcut_token("++plus++"), "+");
    assert_eq!(normalize_shortcut_token("++minus++"), "-");
    assert_eq!(
        expand_dialog_shortcut_keys("+ / -"),
        vec!["+".to_string(), "-".to_string()]
    );
}

/// Pillar 3 Contract Test: Checks bidirectional parity across [`MenuState::new`] (Layer 2),
/// [`ShortcutsDialog::shortcuts`] (Layer 3), and `docs/keyboard_shortcuts.md` (Layer 4).
/// Prevents drift between user-facing shortcut tables and live key handlers.
#[test]
fn test_shortcut_layers_synchronization() {
    let menu = MenuState::new();
    let dialog_shortcuts = ShortcutsDialog::shortcuts();
    let keyboard_shortcuts_doc = load_workspace_doc("keyboard_shortcuts.md");
    let doc_tokens = keyboard_shortcuts_doc
        .as_deref()
        .map(parse_markdown_shortcut_tokens);

    // 1. Specific anti-drift regression assertions in ShortcutsDialog::shortcuts()
    assert!(
        dialog_shortcuts.contains(&ShortcutEntry {
            key: "e",
            description: "Apply Enum",
        }),
        "ShortcutsDialog::shortcuts() must contain ('e', 'Apply Enum')"
    );
    assert!(
        dialog_shortcuts.contains(&ShortcutEntry {
            key: "Shift+e",
            description: "External File",
        }),
        "ShortcutsDialog::shortcuts() must contain ('Shift+e', 'External File')"
    );
    assert!(
        dialog_shortcuts.contains(&ShortcutEntry {
            key: "Alt+Up / Alt+Down",
            description: "Nudge Scope Boundary",
        }),
        "ShortcutsDialog::shortcuts() must contain ('Alt+Up / Alt+Down', 'Nudge Scope Boundary')"
    );
    assert!(
        dialog_shortcuts.contains(&ShortcutEntry {
            key: "o",
            description: "Set Symbolic Offset",
        }),
        "ShortcutsDialog::shortcuts() must contain ('o', 'Set Symbolic Offset')"
    );
    assert!(
        dialog_shortcuts.contains(&ShortcutEntry {
            key: "+ / -",
            description: "Increment/Decrement Symbolic Offset",
        }),
        "ShortcutsDialog::shortcuts() must contain ('+ / -', 'Increment/Decrement Symbolic Offset')"
    );
    assert!(
        !dialog_shortcuts.contains(&ShortcutEntry {
            key: "e",
            description: "External File",
        }),
        "ShortcutsDialog::shortcuts() must NOT list 'e' as 'External File'"
    );

    // 2. Check that docs/keyboard_shortcuts.md documents every ShortcutsDialog entry.
    let mut all_dialog_tokens = Vec::new();
    for entry in dialog_shortcuts {
        if entry.description.is_empty() {
            // Section header or spacer row
            continue;
        }
        let expanded = expand_dialog_shortcut_keys(entry.key);
        assert!(
            !expanded.is_empty(),
            "Shortcut entry ({:?}, {:?}) produced no tokens",
            entry.key,
            entry.description
        );
        for token in expanded {
            if let Some(ref doc_tokens) = doc_tokens {
                assert!(
                    doc_tokens.contains(&token),
                    "ShortcutsDialog entry ({:?}, {:?}) token '{token}' is missing from docs/keyboard_shortcuts.md",
                    entry.key,
                    entry.description
                );
            }
            all_dialog_tokens.push(token);
        }
    }

    // 3. Verify every documented token in docs/keyboard_shortcuts.md is represented in ShortcutsDialog
    // (or is a menu/column navigation key: up, down, left, right, h, l, enter, esc)
    let menu_nav_tokens = ["up", "down", "left", "right", "h", "l", "enter", "esc"];
    if let Some(ref doc_tokens) = doc_tokens {
        for doc_token in doc_tokens {
            assert!(
                all_dialog_tokens.contains(doc_token)
                    || menu_nav_tokens.contains(&doc_token.as_str()),
                "docs/keyboard_shortcuts.md token '{doc_token}' is missing from ShortcutsDialog::shortcuts()"
            );
        }
    }

    // 4. Verify MenuState::new() completeness, External File / Apply Enum / Symbolic Offset shortcuts, and parity with ShortcutsDialog & docs
    let mut found_external_file = false;
    let mut found_routine_scope = false;
    let mut found_relocate_pseudo_pc = false;
    let mut found_apply_enum = false;
    let mut found_symbolic_offset_dialog = false;
    let mut found_inc_symbolic_offset = false;
    let mut found_dec_symbolic_offset = false;
    for category in &menu.categories {
        for item in &category.items {
            if item.is_separator {
                assert!(
                    item.action.is_none() && item.shortcut.is_none(),
                    "Separator in category '{}' must not have action or shortcut",
                    category.name
                );
                continue;
            }
            assert!(
                item.action.is_some(),
                "Non-separator menu item '{} -> {}' must have an AppAction",
                category.name,
                item.name
            );

            if item.name == "Routine (Scope)" {
                found_routine_scope = true;
                assert_eq!(
                    item.shortcut.as_deref(),
                    Some("R"),
                    "Edit -> Routine (Scope) must have shortcut Some(\"R\")"
                );
                assert_eq!(item.action, Some(AppAction::Scope));
            }

            if item.name == "Relocate (Pseudo-PC)..." {
                found_relocate_pseudo_pc = true;
                assert_eq!(
                    item.shortcut.as_deref(),
                    Some("Shift+R"),
                    "Edit -> Relocate (Pseudo-PC)... must have shortcut Some(\"Shift+R\")"
                );
                assert_eq!(item.action, Some(AppAction::OpenAddressRegionDialog));
            }

            if item.name == "External File" {
                found_external_file = true;
                assert_eq!(
                    item.shortcut.as_deref(),
                    Some("Shift+E"),
                    "Edit -> External File must have shortcut Some(\"Shift+E\")"
                );
                assert_eq!(item.action, Some(AppAction::SetExternalFile));
            }

            if item.name == "Apply Enum..." {
                found_apply_enum = true;
                assert_eq!(
                    item.shortcut.as_deref(),
                    Some("E"),
                    "Edit -> Apply Enum... must have shortcut Some(\"E\")"
                );
                assert_eq!(item.action, Some(AppAction::ApplyEnumDialog));
            }

            if item.name == "Symbolic Offset..." {
                found_symbolic_offset_dialog = true;
                assert_eq!(
                    item.shortcut.as_deref(),
                    Some("O"),
                    "Edit -> Symbolic Offset... must have shortcut Some(\"O\")"
                );
                assert_eq!(item.action, Some(AppAction::SymbolicOffsetDialog));
            }

            if item.name == "Increment Symbolic Offset" {
                found_inc_symbolic_offset = true;
                assert_eq!(
                    item.shortcut.as_deref(),
                    Some("+"),
                    "Edit -> Increment Symbolic Offset must have shortcut Some(\"+\")"
                );
                assert_eq!(
                    item.action,
                    Some(AppAction::NudgeSymbolicOffset { delta: 1 })
                );
            }

            if item.name == "Decrement Symbolic Offset" {
                found_dec_symbolic_offset = true;
                assert_eq!(
                    item.shortcut.as_deref(),
                    Some("-"),
                    "Edit -> Decrement Symbolic Offset must have shortcut Some(\"-\")"
                );
                assert_eq!(
                    item.action,
                    Some(AppAction::NudgeSymbolicOffset { delta: -1 })
                );
            }

            if let Some(shortcut) = &item.shortcut {
                let norm = normalize_shortcut_token(shortcut);
                assert!(
                    all_dialog_tokens.contains(&norm),
                    "Menu item '{} -> {}' shortcut '{}' (normalized '{}') is missing from ShortcutsDialog::shortcuts()",
                    category.name,
                    item.name,
                    shortcut,
                    norm
                );
                if let Some(ref doc_tokens) = doc_tokens {
                    assert!(
                        doc_tokens.contains(&norm),
                        "Menu item '{} -> {}' shortcut '{}' (normalized '{}') is missing from docs/keyboard_shortcuts.md",
                        category.name,
                        item.name,
                        shortcut,
                        norm
                    );
                }
            }
        }
    }
    assert!(
        found_routine_scope,
        "MenuState::new() must contain 'Routine (Scope)'"
    );
    assert!(
        found_relocate_pseudo_pc,
        "MenuState::new() must contain 'Relocate (Pseudo-PC)...'"
    );
    assert!(
        found_external_file,
        "MenuState::new() must contain 'External File'"
    );
    assert!(
        found_apply_enum,
        "MenuState::new() must contain 'Apply Enum...'"
    );
    assert!(
        found_symbolic_offset_dialog,
        "MenuState::new() must contain 'Symbolic Offset...'"
    );
    assert!(
        found_inc_symbolic_offset,
        "MenuState::new() must contain 'Increment Symbolic Offset'"
    );
    assert!(
        found_dec_symbolic_offset,
        "MenuState::new() must contain 'Decrement Symbolic Offset'"
    );

    // 5. Verify docs/views.md shortcut tokens and anti-drift invariants (when workspace docs exist)
    if let Some(views_doc) = load_workspace_doc("views.md") {
        let views_tokens = parse_markdown_shortcut_tokens(&views_doc);
        let views_allowed_extra = ["up", "down", "left", "right", "h", "l", "enter", "esc"];
        for view_token in &views_tokens {
            assert!(
                all_dialog_tokens.contains(view_token)
                    || views_allowed_extra.contains(&view_token.as_str()),
                "docs/views.md token '{view_token}' is missing from ShortcutsDialog::shortcuts()"
            );
        }
        assert!(
            views_doc.contains("++shift+e++") && views_doc.contains("**Apply Enum**"),
            "docs/views.md must document ++shift+e++ for External File and ++e++ for Apply Enum"
        );
        assert!(
            views_doc.contains("++o++")
                && views_doc.contains("++plus++")
                && views_doc.contains("++minus++"),
            "docs/views.md must document ++o++ and ++plus++ / ++minus++ for Symbolic Offsets"
        );

        let bitmap_start = views_doc
            .find("## Bitmap View")
            .expect("docs/views.md must contain '## Bitmap View'");
        let bitmap_end = views_doc[bitmap_start..]
            .find("## Debugger View")
            .map(|rel| bitmap_start + rel)
            .expect("docs/views.md must contain '## Debugger View' after Bitmap View");
        let bitmap_section = &views_doc[bitmap_start..bitmap_end];
        let bitmap_tokens = parse_markdown_shortcut_tokens(bitmap_section);
        for expected in ["shift+v", "shift+up", "shift+down", "esc"] {
            assert!(
                bitmap_tokens.contains(&expected.to_string()),
                "docs/views.md Bitmap View section is missing shortcut token '{expected}'"
            );
        }
    }
}

/// Pillar 2 Contract Test (§6.1 / §6.2): Exercises `r` vs `Shift+R` separation, Visual Mode
/// range pre-fill, edit & delete region, `Delete` on `RegionEnd` `}` guard, `PreLabel`
/// `SymbolicOffsetDialog` suggestion, and `ApplyEnumDialog` inside a relocated region.
#[test]
fn test_address_region_dialog_shortcuts() {
    let mut core = Core::new();
    // $0800: LDA $080F,X (BD 0F 08, copy loop indexing `stub_src - 1`); $0803..$080F: NOP; $0810..$0817: relocated LDA #$01 + NOPs
    let mut raw = vec![0xEA; 0x18];
    raw[0..3].copy_from_slice(&[0xBD, 0x0F, 0x08]);
    raw[0x10..0x12].copy_from_slice(&[0xA9, 0x01]);
    core.state
        .load_binary(Addr(0x0800), raw)
        .expect("load region shortcut fixture");
    core.state.block_types = vec![BlockType::Code; 0x18];
    core.state.settings.assembler = Assembler::Kick;
    core.state.enums.insert(
        "StatusBits".to_string(),
        EnumDefinition {
            name: "StatusBits".to_string(),
            description: None,
            variants: BTreeMap::from([(1u16, "ONE".to_string())]),
            source_file: None,
        },
    );
    core.state.disassemble();

    let mut h = ShortcutTestHarness {
        core,
        ui_state: UIState::new(Theme::from_name("Solarized Dark")),
    };
    h.ui_state.file_dialog_current_dir = env::temp_dir();

    // 1. Unshifted `'r'` triggers Scope, NOT AddressRegionDialog.
    let nop_idx = h
        .core
        .state
        .disassembly
        .iter()
        .position(|l| l.file_offset == Some(3))
        .expect("offset 3 line");
    h.ui_state.cursor_index = nop_idx;
    h.press(KeyCode::Char('r'), KeyModifiers::NONE);
    assert!(
        h.ui_state.active_dialog.is_none(),
        "unshifted 'r' must create a Scope, not open AddressRegionDialog"
    );
    assert!(
        h.core
            .state
            .annotations
            .get(Location::Offset(3))
            .and_then(|e| e.scope)
            .is_some(),
        "unshifted 'r' must create a scope at offset 3"
    );
    // Undo the scope so Base Space is clean.
    h.press(KeyCode::Char('u'), KeyModifiers::NONE);
    assert!(h.core.state.annotations.scopes().is_empty());

    // 2. Visual Mode (Shift+V) + cursor movement -> Shift+R pre-fills `[0x10, 0x14)`.
    let r_start_idx = h
        .core
        .state
        .disassembly
        .iter()
        .position(|l| l.file_offset == Some(0x10))
        .expect("offset 0x10 line");
    h.ui_state.cursor_index = r_start_idx;
    h.press(KeyCode::Char('V'), KeyModifiers::SHIFT);
    assert!(h.ui_state.is_visual_mode);
    // Advance 2 lines down to select 3 lines (offsets 0x10..=0x13: `A9 01` is 2 bytes at 0x10, then 0x12, 0x13).
    h.press(KeyCode::Down, KeyModifiers::NONE);
    h.press(KeyCode::Down, KeyModifiers::NONE);
    h.press(KeyCode::Char('R'), KeyModifiers::SHIFT);

    let title = h
        .active_dialog_title()
        .expect("Shift+R must open Relocate Block (Pseudo-PC) dialog");
    assert!(
        title.contains("Relocate Block (Pseudo-PC)"),
        "got title: {title}"
    );
    for ch in "0334".chars() {
        h.press(KeyCode::Char(ch), KeyModifiers::NONE);
    }
    h.press(KeyCode::Enter, KeyModifiers::NONE);
    assert!(
        h.ui_state.active_dialog.is_none(),
        "valid AddAddressRegion Enter must close dialog"
    );
    assert_eq!(h.core.state.address_map.regions().len(), 1);
    let r1 = &h.core.state.address_map.regions()[0];
    assert_eq!(r1.file_start, 0x10);
    assert_eq!(r1.file_end, 0x14);
    assert_eq!(r1.pre_label, None);
    assert_eq!(
        r1.kind,
        RegionKind::Relocated {
            runtime_origin: Addr(0x0334)
        }
    );

    // Undo / Redo removes and restores R1 cleanly.
    h.press(KeyCode::Char('u'), KeyModifiers::NONE);
    assert!(h.core.state.address_map.regions().is_empty());
    h.press(KeyCode::Char('r'), KeyModifiers::CONTROL);
    assert_eq!(h.core.state.address_map.regions().len(), 1);

    // Press `l` on RegionStart(R1) to attach Pre-Label `"stub_src"` cleanly.
    let r1_header_idx = h
        .core
        .state
        .disassembly
        .iter()
        .position(|l| l.kind == DisassemblyLineKind::RegionStart(RegionId(1)))
        .expect("RegionStart(R1) line");
    h.ui_state.cursor_index = r1_header_idx;
    h.press(KeyCode::Char('l'), KeyModifiers::NONE);
    let pre_title = h
        .active_dialog_title()
        .expect("'l' on RegionStart must open Pre-Label dialog");
    assert!(pre_title.contains("Pre-Label"), "got title: {pre_title}");
    for ch in "stub_src".chars() {
        h.press(KeyCode::Char(ch), KeyModifiers::NONE);
    }
    h.press(KeyCode::Enter, KeyModifiers::NONE);
    assert!(
        h.ui_state.active_dialog.is_none(),
        "valid Pre-Label Enter must close dialog"
    );
    assert_eq!(
        h.core.state.address_map.regions()[0].pre_label.as_deref(),
        Some("stub_src")
    );

    // 3. `o` on `LDA $080F,X` suggests PreLabel `"stub_src - 1"` cleanly.
    let copy_idx = h
        .core
        .state
        .disassembly
        .iter()
        .position(|l| l.file_offset == Some(0))
        .expect("copy loop at offset 0");
    h.ui_state.cursor_index = copy_idx;
    h.press(KeyCode::Char('o'), KeyModifiers::NONE);
    let dialog = h
        .ui_state
        .active_dialog
        .take()
        .expect("SymbolicOffsetDialog");
    let mut sym_term = Terminal::new(TestBackend::new(100, 30)).expect("create 100x30 terminal");
    sym_term
        .draw(|f| dialog.render(f, f.area(), &h.core.state, &mut h.ui_state))
        .expect("draw SymbolicOffsetDialog");
    h.ui_state.active_dialog = Some(dialog);
    let rendered_sym: String = sym_term
        .backend()
        .buffer()
        .content()
        .iter()
        .map(Cell::symbol)
        .collect();
    assert!(
        rendered_sym.contains("stub_src - 1"),
        "Expected SymbolicOffsetDialog to surface pre-label suggestion 'stub_src - 1', got:\n{rendered_sym}"
    );
    h.dismiss_dialog();

    // 4. `e` (`ApplyEnumDialog`) works inside R1 (`$0334 < $0801`).
    let r1_lda_idx = h
        .core
        .state
        .disassembly
        .iter()
        .position(|l| l.file_offset == Some(0x10))
        .expect("R1 LDA #$01 at offset 0x10");
    h.ui_state.cursor_index = r1_lda_idx;
    h.press(KeyCode::Char('e'), KeyModifiers::NONE);
    assert!(
        h.active_dialog_title()
            .is_some_and(|t| t.contains("Apply Enum")),
        "expected Apply Enum dialog inside R1 ($0334 < $0801)"
    );
    h.press(KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(
        h.core
            .state
            .annotations
            .get(Location::Offset(0x10))
            .and_then(|e| e.enum_usage.as_deref()),
        Some("StatusBits")
    );

    // 5. `Delete` on KickAssembler `RegionEnd` (`}`) must NEVER trigger RemoveScope (Landmine 1.5).
    h.core.state.annotations.update(Location::Offset(3), |e| {
        e.scope = Some(5);
    });
    h.core.state.disassemble();
    let region_end_idx = h
        .core
        .state
        .disassembly
        .iter()
        .position(|l| l.kind == DisassemblyLineKind::RegionEnd(RegionId(1)))
        .expect("RegionEnd(R1) line");
    assert_eq!(h.core.state.disassembly[region_end_idx].mnemonic, "}");
    h.ui_state.cursor_index = region_end_idx;
    h.press(KeyCode::Delete, KeyModifiers::NONE);
    assert_eq!(
        h.core.state.annotations.scopes().len(),
        1,
        "Delete on RegionEnd `}}` must not remove unrelated scopes"
    );

    // 6. Pressing `Shift+R` inside R1 opens Edit dialog and `< Delete Region >` removes R1.
    let inside_r1_idx = h
        .core
        .state
        .disassembly
        .iter()
        .position(|l| l.file_offset == Some(0x10))
        .expect("R1 line");
    h.ui_state.cursor_index = inside_r1_idx;
    h.press(KeyCode::Char('R'), KeyModifiers::NONE);
    let edit_title = h
        .active_dialog_title()
        .expect("Shift+R inside R1 must open Edit dialog");
    assert!(
        edit_title.contains("Edit Relocated Region (R1)"),
        "got title: {edit_title}"
    );
    // RuntimeOrigin -> StartAddress -> EndAddress -> Name -> Isolate -> Confirm -> Delete (6 Tabs)
    for _ in 0..6 {
        h.press(KeyCode::Tab, KeyModifiers::NONE);
    }
    h.press(KeyCode::Enter, KeyModifiers::NONE);
    assert!(
        h.core.state.address_map.regions().is_empty(),
        "Delete Region button must remove R1"
    );
}

#[test]
fn test_scope_hybrid_create_and_edit_dialog_end_to_end() {
    let mut core = Core::new();
    // $0800: NOP, NOP, RTS, NOP, NOP
    core.state
        .load_binary(Addr(0x0800), vec![0xEA, 0xEA, 0x60, 0xEA, 0xEA])
        .expect("load fixture");
    core.state.block_types = vec![BlockType::Code; 5];
    core.state.disassemble();

    let mut h = ShortcutTestHarness {
        core,
        ui_state: UIState::new(Theme::default()),
    };
    h.ui_state.file_dialog_current_dir = env::temp_dir();

    // 1. Pressing `r` on an unscoped instruction creates a scope immediately without opening a dialog.
    let start_idx = h.line_index_for_addr(Addr(0x0800));
    h.ui_state.cursor_index = start_idx;
    h.press(KeyCode::Char('r'), KeyModifiers::NONE);
    assert!(
        h.ui_state.active_dialog.is_none(),
        "creating a new scope with 'r' must not open a dialog"
    );
    assert_eq!(h.core.state.annotations.scopes().get(&0), Some(&2));
    assert_eq!(
        h.core.state.labels[&Location::Offset(0)][0].name,
        "scope_0800"
    );

    // 2. Pressing `r` again inside the scope opens "Edit Routine (Scope)".
    let inside_idx = h.line_index_for_addr(Addr(0x0801));
    h.ui_state.cursor_index = inside_idx;
    h.press(KeyCode::Char('r'), KeyModifiers::NONE);
    let title = h
        .active_dialog_title()
        .expect("second 'r' inside scope must open Edit Routine (Scope) dialog");
    assert!(
        title.contains("Edit Routine (Scope)"),
        "unexpected scope dialog title: {title}"
    );

    // 3. Ctrl+U clears the label, type `my_routine`, Tab to End Address, Ctrl+U + `0804`, Enter applies atomically.
    h.press(KeyCode::Char('u'), KeyModifiers::CONTROL);
    for ch in "my_routine".chars() {
        h.press(KeyCode::Char(ch), KeyModifiers::NONE);
    }
    h.press(KeyCode::Tab, KeyModifiers::NONE); // StartAddress
    h.press(KeyCode::Tab, KeyModifiers::NONE); // EndAddress
    h.press(KeyCode::Char('u'), KeyModifiers::CONTROL);
    for ch in "0804".chars() {
        h.press(KeyCode::Char(ch), KeyModifiers::NONE);
    }
    h.press(KeyCode::Enter, KeyModifiers::NONE);
    assert!(
        h.ui_state.active_dialog.is_none(),
        "valid Enter in ScopeDialog must close dialog"
    );
    assert_eq!(h.core.state.annotations.scopes().get(&0), Some(&4));
    assert_eq!(
        h.core.state.labels[&Location::Offset(0)][0].name,
        "my_routine"
    );

    // 4. Single Undo (`u`) reverts both label and boundary; Ctrl+R redoes both.
    h.press(KeyCode::Char('u'), KeyModifiers::NONE);
    assert_eq!(h.core.state.annotations.scopes().get(&0), Some(&2));
    assert_eq!(
        h.core.state.labels[&Location::Offset(0)][0].name,
        "scope_0800"
    );
    h.press(KeyCode::Char('r'), KeyModifiers::CONTROL);
    assert_eq!(h.core.state.annotations.scopes().get(&0), Some(&4));
    assert_eq!(
        h.core.state.labels[&Location::Offset(0)][0].name,
        "my_routine"
    );

    // 5. Pressing `r` inside the scope and choosing `< Delete Scope >` deletes the scope and closes the dialog.
    let updated_idx = h.line_index_for_addr(Addr(0x0802));
    h.ui_state.cursor_index = updated_idx;
    h.press(KeyCode::Char('r'), KeyModifiers::NONE);
    assert!(h.active_dialog_title().is_some());
    // Label -> StartAddress -> EndAddress -> Variables -> Save -> Delete (5 Tabs)
    for _ in 0..5 {
        h.press(KeyCode::Tab, KeyModifiers::NONE);
    }
    h.press(KeyCode::Enter, KeyModifiers::NONE);
    assert!(
        h.ui_state.active_dialog.is_none(),
        "Delete Scope button must close ScopeDialog"
    );
    assert!(
        h.core.state.annotations.scopes().is_empty(),
        "Delete Scope button must remove the scope"
    );
}
