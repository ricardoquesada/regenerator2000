//! Top-level menu bar state, hierarchy definition, and context-sensitive item availability.
//!
//! [`MenuState::new`] defines Layer 2 of the 4-layer keyboard shortcut architecture.
//! [`MenuState::update_availability`] enables or disables menu items for the active pane,
//! document state, and cursor mode.

use crate::state::AppState;
use crate::state::actions::AppAction;
use crate::ui_state::ActivePane;
use ratatui::layout::Rect;
use regenerator2000_core::cpu::AddressingMode;

/// Column width measurements for rendering a popup menu category.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MenuColumnWidths {
    /// Maximum character width among item display names in the category.
    pub name: usize,
    /// Maximum character width among shortcut labels in the category.
    pub shortcut: usize,
}

/// Whether a previous search query is available for `Find Next` / `Find Previous`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchHistory {
    /// No prior search query has been entered.
    Empty,
    /// A prior search query exists.
    HasQuery,
}

/// State of the top-level application menu bar (Layer 2 of the keyboard shortcut architecture).
#[derive(Default)]
pub struct MenuState {
    /// Whether a menu popup is currently open.
    pub active: bool,
    /// Top-level menu categories ordered left-to-right across the menu bar.
    pub categories: Vec<MenuCategory>,
    /// Index of the currently highlighted category in [`Self::categories`].
    pub selected_category: usize,
    /// Index of the currently highlighted item within the active category, if any.
    pub selected_item: Option<usize>,
}

impl MenuState {
    /// Constructs the canonical menu bar hierarchy with shortcut labels and [`AppAction`] bindings.
    ///
    /// The Pillar 3 contract test checks every shortcut against `ShortcutsDialog::shortcuts`
    /// and `docs/keyboard_shortcuts.md`.
    #[must_use]
    pub fn new() -> Self {
        Self {
            active: false,
            categories: vec![
                MenuCategory {
                    name: "File".to_string(),
                    accelerator: 'f',
                    items: vec![
                        MenuItem::new("Open...", Some("Ctrl+O"), Some(AppAction::Open)),
                        MenuItem::new(
                            "Open Recents...",
                            Some("Alt+O"),
                            Some(AppAction::OpenRecent),
                        ),
                        MenuItem::new("Save", Some("Ctrl+S"), Some(AppAction::Save)),
                        MenuItem::new("Save As...", Some("Alt+S"), Some(AppAction::SaveAs)),
                        MenuItem::separator(),
                        MenuItem::new("Export to .asm", Some("Ctrl+E"), Some(AppAction::ExportAsm)),
                        MenuItem::new(
                            "Export to .asm as...",
                            Some("Alt+E"),
                            Some(AppAction::ExportAsmAs),
                        ),
                        MenuItem::new("Export to .html", None, Some(AppAction::ExportHtml)),
                        MenuItem::new("Export to .html as...", None, Some(AppAction::ExportHtmlAs)),
                        MenuItem::new("Verify Export...", None, Some(AppAction::VerifyExport)),
                        MenuItem::separator(),
                        MenuItem::new(
                            "Import VICE Labels...",
                            None,
                            Some(AppAction::ImportViceLabels),
                        ),
                        MenuItem::new(
                            "Export VICE Labels...",
                            None,
                            Some(AppAction::ExportViceLabels),
                        ),
                        MenuItem::separator(),
                        MenuItem::new("Unpack Binary...", None, Some(AppAction::UnpackDialog)),
                        MenuItem::new("File Info...", None, Some(AppAction::FileInfo)),
                        MenuItem::separator(),
                        MenuItem::new("Start MCP Server", None, Some(AppAction::StartMcpServer)),
                        MenuItem::new("Stop MCP Server", None, Some(AppAction::StopMcpServer)),
                        MenuItem::separator(),
                        MenuItem::new("Settings", Some("Alt+P"), Some(AppAction::SystemSettings)),
                        MenuItem::separator(),
                        MenuItem::new("Exit", Some("Ctrl+Q"), Some(AppAction::Exit)),
                    ],
                },
                MenuCategory {
                    name: "Edit".to_string(),
                    accelerator: 't',
                    items: vec![
                        MenuItem::new("Undo", Some("U"), Some(AppAction::Undo)),
                        MenuItem::new("Redo", Some("Ctrl+R"), Some(AppAction::Redo)),
                        MenuItem::separator(),
                        MenuItem::new("Routine (Scope)", Some("R"), Some(AppAction::Scope)),
                        MenuItem::new(
                            "Relocate (Pseudo-PC)...",
                            Some("Shift+R"),
                            Some(AppAction::OpenAddressRegionDialog),
                        ),
                        MenuItem::separator(),
                        MenuItem::new(
                            "Disassemble Address",
                            Some("D"),
                            Some(AppAction::DisassembleAddress),
                        ),
                        MenuItem::new("Code", Some("C"), Some(AppAction::Code)),
                        MenuItem::new("Byte", Some("B"), Some(AppAction::Byte)),
                        MenuItem::new("Word", Some("W"), Some(AppAction::Word)),
                        MenuItem::new("Address", Some("A"), Some(AppAction::Address)),
                        MenuItem::new("Lo/Hi Word Table", Some(","), Some(AppAction::SetLoHiWord)),
                        MenuItem::new("Hi/Lo Word Table", Some("."), Some(AppAction::SetHiLoWord)),
                        MenuItem::new(
                            "Lo/Hi Address Table",
                            Some("<"),
                            Some(AppAction::SetLoHiAddress),
                        ),
                        MenuItem::new(
                            "Hi/Lo Address Table",
                            Some(">"),
                            Some(AppAction::SetHiLoAddress),
                        ),
                        MenuItem::new(
                            "Pack Lo/Hi Address",
                            Some("["),
                            Some(AppAction::PackLoHiAddress),
                        ),
                        MenuItem::new(
                            "Pack Hi/Lo Address",
                            Some("]"),
                            Some(AppAction::PackHiLoAddress),
                        ),
                        MenuItem::new("PETSCII Text", Some("P"), Some(AppAction::PetsciiText)),
                        MenuItem::new(
                            "Screencode Text",
                            Some("S"),
                            Some(AppAction::ScreencodeText),
                        ),
                        MenuItem::new(
                            "External File",
                            Some("Shift+E"),
                            Some(AppAction::SetExternalFile),
                        ),
                        MenuItem::new("Undefined", Some("?"), Some(AppAction::Undefined)),
                        MenuItem::separator(),
                        MenuItem::new(
                            "Next Imm. Mode Format",
                            Some("i"),
                            Some(AppAction::NextImmediateFormat),
                        ),
                        MenuItem::new(
                            "Prev Imm. Mode Format",
                            Some("Shift+I"),
                            Some(AppAction::PreviousImmediateFormat),
                        ),
                        MenuItem::separator(),
                        MenuItem::new("Side Comment", Some(";"), Some(AppAction::SideComment)),
                        MenuItem::new("Line Comment", Some(":"), Some(AppAction::LineComment)),
                        MenuItem::new("Set Label", Some("L"), Some(AppAction::SetLabel)),
                        MenuItem::new(
                            "Symbolic Offset...",
                            Some("O"),
                            Some(AppAction::SymbolicOffsetDialog),
                        ),
                        MenuItem::new(
                            "Increment Symbolic Offset",
                            Some("+"),
                            Some(AppAction::NudgeSymbolicOffset { delta: 1 }),
                        ),
                        MenuItem::new(
                            "Decrement Symbolic Offset",
                            Some("-"),
                            Some(AppAction::NudgeSymbolicOffset { delta: -1 }),
                        ),
                        MenuItem::new(
                            "Toggle Bookmark",
                            Some("Ctrl+B"),
                            Some(AppAction::ToggleBookmark),
                        ),
                        MenuItem::new(
                            "List Bookmarks...",
                            Some("Ctrl+Shift+B"),
                            Some(AppAction::ListBookmarks),
                        ),
                        MenuItem::new("Apply Enum...", Some("E"), Some(AppAction::ApplyEnumDialog)),
                        MenuItem::new("Manage Enums...", None, Some(AppAction::ManageEnums)),
                        MenuItem::separator(),
                        MenuItem::new(
                            "Toggle Splitter",
                            Some("|"),
                            Some(AppAction::ToggleSplitter),
                        ),
                        MenuItem::new(
                            "Toggle Collapsed Block",
                            Some("Ctrl+K"),
                            Some(AppAction::ToggleCollapsedBlock),
                        ),
                        MenuItem::separator(),
                        MenuItem::new("Change Origin", None, Some(AppAction::ChangeOrigin)),
                        MenuItem::separator(),
                        MenuItem::new("Analyze", Some("Ctrl+A"), Some(AppAction::Analyze)),
                        MenuItem::new("Decode BASIC", None, Some(AppAction::DecodeBasic)),
                        MenuItem::separator(),
                        MenuItem::new(
                            "Document Settings",
                            Some("Alt+D"),
                            Some(AppAction::DocumentSettings),
                        ),
                    ],
                },
                MenuCategory {
                    name: "Jump".to_string(),
                    accelerator: 'j',
                    items: vec![
                        MenuItem::new(
                            "Jump to address...",
                            Some("Alt+G"),
                            Some(AppAction::JumpToAddress),
                        ),
                        MenuItem::new(
                            "Jump to line...",
                            Some("Alt+Shift+G"),
                            Some(AppAction::JumpToLine),
                        ),
                        MenuItem::new(
                            "Jump to operand",
                            Some("Enter"),
                            Some(AppAction::JumpToOperand),
                        ),
                        MenuItem::separator(),
                        MenuItem::new(
                            "Next Unexplored Block",
                            Some("Ctrl+N"),
                            Some(AppAction::JumpNextUnexplored),
                        ),
                        MenuItem::new(
                            "Prev Unexplored Block",
                            Some("Ctrl+Shift+N"),
                            Some(AppAction::JumpPrevUnexplored),
                        ),
                    ],
                },
                MenuCategory {
                    name: "Search".to_string(),
                    accelerator: 'r',
                    items: vec![
                        MenuItem::new("Search...", Some("Ctrl+F"), Some(AppAction::Search)),
                        MenuItem::new("Find Next", Some("F3"), Some(AppAction::FindNext)),
                        MenuItem::new(
                            "Find Previous",
                            Some("Shift+F3"),
                            Some(AppAction::FindPrevious),
                        ),
                        MenuItem::new(
                            "Go to symbol...",
                            Some("Ctrl+P"),
                            Some(AppAction::GoToSymbol),
                        ),
                        MenuItem::new(
                            "Find References...",
                            Some("Ctrl+X"),
                            Some(AppAction::FindReferences),
                        ),
                    ],
                },
                MenuCategory {
                    name: "View".to_string(),
                    accelerator: 'v',
                    items: vec![
                        MenuItem::new(
                            "Next Hex Dump Mode",
                            Some("M"),
                            Some(AppAction::HexdumpViewModeNext),
                        ),
                        MenuItem::new(
                            "Prev Hex Dump Mode",
                            Some("Shift+M"),
                            Some(AppAction::HexdumpViewModePrev),
                        ),
                        MenuItem::new(
                            "Toggle Multicolor Sprites",
                            Some("M"),
                            Some(AppAction::ToggleSpriteMulticolor),
                        ),
                        MenuItem::new(
                            "Toggle Multicolor Bitmap",
                            Some("M"),
                            Some(AppAction::ToggleBitmapMulticolor),
                        ),
                        MenuItem::new(
                            "Toggle Multicolor Charset",
                            Some("M"),
                            Some(AppAction::ToggleCharsetMulticolor),
                        ),
                        MenuItem::separator(),
                        MenuItem::new(
                            "Toggle Blocks View",
                            Some("Alt+1"),
                            Some(AppAction::ToggleBlocksView),
                        ),
                        MenuItem::new(
                            "Cycle Hex Dump (16/8/Off)",
                            Some("Alt+2"),
                            Some(AppAction::ToggleHexDump),
                        ),
                        MenuItem::new(
                            "Cycle Sprites (2-Col/1-Col/Off)",
                            Some("Alt+3"),
                            Some(AppAction::ToggleSpritesView),
                        ),
                        MenuItem::new(
                            "Cycle Charset (8-Col/4-Col/Off)",
                            Some("Alt+4"),
                            Some(AppAction::ToggleCharsetView),
                        ),
                        MenuItem::new(
                            "Toggle Bitmap View",
                            Some("Alt+5"),
                            Some(AppAction::ToggleBitmapView),
                        ),
                        MenuItem::new(
                            "Toggle Debugger View",
                            Some("Alt+6"),
                            Some(AppAction::ToggleDebuggerView),
                        ),
                    ],
                },
                MenuCategory {
                    name: "Debugger".to_string(),
                    accelerator: 'u',
                    items: vec![
                        MenuItem::new("Connect to VICE...", None, Some(AppAction::ViceConnect)),
                        MenuItem::new(
                            "Disconnect from VICE",
                            None,
                            Some(AppAction::ViceDisconnect),
                        ),
                        MenuItem::separator(),
                        MenuItem::new("Step Instruction", Some("F7"), Some(AppAction::ViceStep)),
                        MenuItem::new("Step Over", Some("F8"), Some(AppAction::ViceStepOver)),
                        MenuItem::new("Step Out", Some("Shift+F8"), Some(AppAction::ViceStepOut)),
                        MenuItem::new("Continue", Some("F9"), Some(AppAction::ViceContinue)),
                        MenuItem::new(
                            "Run to Cursor",
                            Some("F4"),
                            Some(AppAction::ViceRunToCursor),
                        ),
                        MenuItem::new(
                            "Toggle Breakpoint",
                            Some("F2"),
                            Some(AppAction::ViceToggleBreakpoint),
                        ),
                        MenuItem::new(
                            "Toggle Breakpoint...",
                            Some("Shift+F2"),
                            Some(AppAction::ViceBreakpointDialog),
                        ),
                        MenuItem::new(
                            "Watchpoint...",
                            Some("F6"),
                            Some(AppAction::ViceToggleWatchpoint),
                        ),
                        MenuItem::new(
                            "Memory Dump...",
                            Some("M"),
                            Some(AppAction::ViceMemoryDumpDialog),
                        ),
                    ],
                },
                MenuCategory {
                    name: "Help".to_string(),
                    accelerator: 'h',
                    items: vec![
                        MenuItem::new(
                            "Keyboard Shortcuts",
                            None,
                            Some(AppAction::KeyboardShortcuts),
                        ),
                        MenuItem::separator(),
                        MenuItem::new("Documentation", None, Some(AppAction::OpenDocumentation)),
                        MenuItem::new("Examples", None, Some(AppAction::OpenExamples)),
                        MenuItem::separator(),
                        MenuItem::new("About", None, Some(AppAction::About)),
                    ],
                },
            ],
            selected_category: 0,
            selected_item: None,
        }
    }

    /// Selects the category matching `accelerator` (case-insensitive) and highlights its first
    /// enabled item. Returns `true` when a category matches.
    pub fn select_category_by_accelerator(&mut self, accelerator: char) -> bool {
        if let Some(pos) = self
            .categories
            .iter()
            .position(|c| c.accelerator.eq_ignore_ascii_case(&accelerator))
        {
            self.selected_category = pos;
            self.select_first_enabled_item();
            true
        } else {
            false
        }
    }

    /// Advances focus to the next top-level menu category, wrapping around.
    pub fn next_category(&mut self) {
        self.selected_category = (self.selected_category + 1) % self.categories.len();
        // If we are active, select the first non-separator item
        if self.active {
            self.select_first_enabled_item();
        }
    }

    /// Moves focus to the previous top-level menu category, wrapping around.
    pub fn previous_category(&mut self) {
        if self.selected_category == 0 {
            self.selected_category = self.categories.len() - 1;
        } else {
            self.selected_category -= 1;
        }
        if self.active {
            self.select_first_enabled_item();
        }
    }

    /// Moves item selection to the next enabled, non-separator item in the active category.
    pub fn next_item(&mut self) {
        let count = self.categories[self.selected_category].items.len();
        if count == 0 {
            return;
        }
        let mut next = match self.selected_item {
            Some(current) => (current + 1) % count,
            None => 0,
        };

        // Skip separators and disabled items.
        // Iterate at most `count` times to avoid an infinite loop.
        for _ in 0..count {
            let item = &self.categories[self.selected_category].items[next];
            if !item.is_separator && !item.disabled {
                self.selected_item = Some(next);
                return;
            }
            next = (next + 1) % count;
        }
    }

    /// Moves item selection to the previous enabled, non-separator item in the active category.
    pub fn previous_item(&mut self) {
        let count = self.categories[self.selected_category].items.len();
        if count == 0 {
            return;
        }
        let current = self.selected_item.unwrap_or(0);

        let mut prev = if current == 0 { count - 1 } else { current - 1 };

        // We iterate at most `count` times to avoid infinite loop
        for _ in 0..count {
            let item = &self.categories[self.selected_category].items[prev];
            if !item.is_separator && !item.disabled {
                self.selected_item = Some(prev);
                return;
            }
            prev = if prev == 0 { count - 1 } else { prev - 1 };
        }
    }

    /// Moves item selection to the next enabled, non-separator item without wrapping.
    pub fn next_item_clamped(&mut self) {
        let items = &self.categories[self.selected_category].items;
        let start = self.selected_item.map_or(0, |cur| cur + 1);
        for (idx, item) in items.iter().enumerate().skip(start) {
            if !item.is_separator && !item.disabled {
                self.selected_item = Some(idx);
                return;
            }
        }
    }

    /// Moves item selection to the previous enabled, non-separator item without wrapping.
    pub fn previous_item_clamped(&mut self) {
        let items = &self.categories[self.selected_category].items;
        let Some(current) = self.selected_item else {
            self.select_first_enabled_item();
            return;
        };
        for idx in (0..current).rev() {
            let item = &items[idx];
            if !item.is_separator && !item.disabled {
                self.selected_item = Some(idx);
                return;
            }
        }
    }

    /// Selects the first enabled, non-separator item in the active category, if any.
    pub fn select_first_enabled_item(&mut self) {
        let items = &self.categories[self.selected_category].items;
        for (i, item) in items.iter().enumerate() {
            if !item.is_separator && !item.disabled {
                self.selected_item = Some(i);
                return;
            }
        }
        self.selected_item = None;
    }

    /// Selects the last enabled, non-separator item in the active category, if any.
    pub fn select_last_enabled_item(&mut self) {
        let items = &self.categories[self.selected_category].items;
        for (i, item) in items.iter().enumerate().rev() {
            if !item.is_separator && !item.disabled {
                self.selected_item = Some(i);
                return;
            }
        }
        self.selected_item = None;
    }

    /// Computes the screen rectangle for the active category popup menu, clamped to `term_area`.
    #[must_use]
    pub fn popup_rect(&self, bar_area: Rect, term_area: Rect) -> Rect {
        if self.categories.is_empty() || self.selected_category >= self.categories.len() {
            return Rect::default();
        }
        let mut x_offset = 0u16;
        for category in &self.categories[..self.selected_category] {
            x_offset = x_offset.saturating_add(category.bar_width());
        }

        let category = &self.categories[self.selected_category];
        let width = category.popup_width();
        let height = category.items.len() as u16 + 2;

        let area = Rect::new(
            bar_area.x.saturating_add(x_offset),
            bar_area.y.saturating_add(1),
            width,
            height,
        );
        area.intersection(term_area)
    }

    /// Computes the vertical list scroll offset for a popup with `inner_height` visible item rows.
    #[must_use]
    pub fn popup_scroll_offset(&self, inner_height: usize) -> usize {
        if inner_height == 0 || self.selected_category >= self.categories.len() {
            return 0;
        }
        let total_items = self.categories[self.selected_category].items.len();
        if total_items <= inner_height {
            return 0;
        }
        let Some(selected) = self.selected_item else {
            return 0;
        };
        if selected < inner_height {
            0
        } else {
            (selected + 1 - inner_height).min(total_items.saturating_sub(inner_height))
        }
    }

    /// Updates `disabled` state on every menu item for the current document, cursor, and pane.
    pub fn update_availability(
        &mut self,
        app_state: &AppState,
        cursor_index: usize,
        search_history: SearchHistory,
        active_pane: ActivePane,
    ) {
        let has_document = !app_state.raw_data.is_empty();
        for category in &mut self.categories {
            for item in &mut category.items {
                if let Some(action) = &item.action {
                    if (action.requires_document() && !has_document)
                        || !action.is_available_in_pane(active_pane)
                    {
                        item.disabled = true;
                    } else {
                        // Context-specific checks
                        match action {
                            AppAction::FindNext | AppAction::FindPrevious => {
                                item.disabled = search_history == SearchHistory::Empty;
                            }
                            AppAction::PackLoHiAddress | AppAction::PackHiLoAddress => {
                                let mut is_valid = false;
                                if has_document
                                    && active_pane == ActivePane::Disassembly
                                    && let Some(line) = app_state.disassembly.get(cursor_index)
                                    && let Some(opcode) = &line.opcode
                                    && opcode.mode == AddressingMode::Immediate
                                    && (opcode.mnemonic == "LDA"
                                        || opcode.mnemonic == "LDX"
                                        || opcode.mnemonic == "LDY")
                                {
                                    is_valid = true;
                                }
                                item.disabled = !is_valid;
                            }
                            AppAction::NextImmediateFormat | AppAction::PreviousImmediateFormat => {
                                let mut is_immediate = false;
                                if has_document
                                    && active_pane == ActivePane::Disassembly
                                    && let Some(line) = app_state.disassembly.get(cursor_index)
                                    && let Some(opcode) = &line.opcode
                                    && opcode.mode == AddressingMode::Immediate
                                {
                                    is_immediate = true;
                                }
                                item.disabled = !is_immediate;
                            }
                            AppAction::Undo => {
                                item.disabled = !app_state.undo_stack.can_undo();
                            }
                            AppAction::Redo => {
                                item.disabled = !app_state.undo_stack.can_redo();
                            }
                            AppAction::ViceConnect => {
                                item.disabled = app_state.is_vice_connected();
                            }
                            AppAction::StartMcpServer => {
                                item.disabled = app_state.mcp_server_running;
                            }
                            AppAction::StopMcpServer => {
                                item.disabled = !app_state.mcp_server_running;
                            }
                            AppAction::ViceDisconnect
                            | AppAction::ViceToggleBreakpoint
                            | AppAction::ViceBreakpointDialog
                            | AppAction::ViceToggleWatchpoint
                            | AppAction::ViceMemoryDumpDialog => {
                                item.disabled = !app_state.is_vice_connected();
                            }
                            AppAction::ViceStep
                            | AppAction::ViceStepOver
                            | AppAction::ViceStepOut
                            | AppAction::ViceContinue
                            | AppAction::ViceRunToCursor => {
                                item.disabled =
                                    !app_state.is_vice_connected() || app_state.vice_state.running;
                            }
                            _ => item.disabled = false,
                        }
                    }
                }
            }
        }

        if self.active {
            let needs_reselect =
                self.categories
                    .get(self.selected_category)
                    .is_some_and(|category| {
                        self.selected_item
                            .and_then(|selected| category.items.get(selected))
                            .is_none_or(|item| item.is_separator || item.disabled)
                    });
            if needs_reselect {
                self.select_first_enabled_item();
            }
        }
    }
}

/// Top-level menu category displayed on the application menu bar.
pub struct MenuCategory {
    /// Display name of the category (e.g. `"File"`, `"Edit"`).
    pub name: String,
    /// Case-insensitive `Alt+<key>` accelerator character for opening this category.
    pub accelerator: char,
    /// Items and separators listed in this category's popup menu.
    pub items: Vec<MenuItem>,
}

impl MenuCategory {
    /// Returns the rendered cell width of this category on the top menu bar (`" <name> "`).
    #[must_use]
    pub fn bar_width(&self) -> u16 {
        self.name.len() as u16 + 2
    }

    /// Returns the maximum name and shortcut widths across all items in this category.
    #[must_use]
    pub fn column_widths(&self) -> MenuColumnWidths {
        let mut max_name_len = 0usize;
        let mut max_shortcut_len = 0usize;
        for item in &self.items {
            max_name_len = max_name_len.max(item.name.len());
            max_shortcut_len = max_shortcut_len.max(item.shortcut.as_ref().map_or(0, String::len));
        }
        MenuColumnWidths {
            name: max_name_len,
            shortcut: max_shortcut_len,
        }
    }

    /// Returns the outer popup width (including 1-cell left/right borders), with a minimum of 20.
    #[must_use]
    pub fn popup_width(&self) -> u16 {
        let widths = self.column_widths();
        let content_width = widths.name + 2 + widths.shortcut;
        (content_width as u16 + 2).max(20)
    }
}

/// Single entry or separator line inside a [`MenuCategory`] popup menu.
#[derive(Clone)]
pub struct MenuItem {
    /// Visible item label (empty for separator rows).
    pub name: String,
    /// Optional right-aligned keyboard shortcut hint shown next to [`Self::name`].
    pub shortcut: Option<String>,
    /// Whether this entry renders as a horizontal separator line.
    pub is_separator: bool,
    /// [`AppAction`] triggered when the user activates this item.
    pub action: Option<AppAction>,
    /// Whether the item is currently grayed out and non-selectable.
    pub disabled: bool,
}

impl MenuItem {
    /// Creates an enabled menu item with an optional shortcut hint and action.
    #[must_use]
    pub fn new(name: &str, shortcut: Option<&str>, action: Option<AppAction>) -> Self {
        Self {
            name: name.to_string(),
            shortcut: shortcut.map(ToString::to_string),
            is_separator: false,
            action,
            disabled: false,
        }
    }

    /// Creates a horizontal separator row.
    #[must_use]
    pub fn separator() -> Self {
        Self {
            name: String::new(),
            shortcut: None,
            is_separator: true,
            action: None,
            disabled: false,
        }
    }
}
