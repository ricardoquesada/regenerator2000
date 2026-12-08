//! Central application engine that coordinates [`AppState`], [`CoreViewState`], and action dispatch.

use crate::action_handlers::{
    ActionContext, DebugActionHandler, DisassemblyActionHandler, DomainActionHandler,
    FileActionHandler, NavigationActionHandler,
};
use crate::event::{CoreEvent, DialogType};
use crate::navigation;
use crate::state::actions::AppAction;
use crate::state::{AppState, ProjectSaveContext};
use crate::view_state::{ActivePane, CoreViewState};

/// Owns the persistent [`AppState`] and transient [`CoreViewState`] for a session.
///
/// Frontends dispatch semantic actions through [`Core::apply_action`].
pub struct Core {
    /// Persistent application state (memory, disassembly, labels, and configuration).
    pub state: AppState,
    /// Transient view state (cursor indices, active pane, and scroll offsets).
    pub view: CoreViewState,
}

impl Core {
    /// Creates a default [`Core`] engine instance.
    #[must_use]
    pub fn new() -> Self {
        Self {
            state: AppState::new(),
            view: CoreViewState::new(),
        }
    }

    /// Applies `action` to the engine and returns the resulting [`CoreEvent`] list.
    pub fn apply_action(&mut self, mut action: AppAction) -> Vec<CoreEvent> {
        let mut events = Vec::new();

        // Request user confirmation before running a destructive action with unsaved changes.
        if action.is_destructive() && self.state.is_dirty() {
            events.push(CoreEvent::DialogRequested(DialogType::Confirmation {
                title: "Unsaved Changes".to_string(),
                message: "You have unsaved changes. Proceed anyway?".to_string(),
                action,
            }));
            return events;
        }

        // Unwrap any confirmation wrappers before dispatching to domain handlers.
        while let AppAction::Confirmed(inner) = action {
            action = *inner;
        }

        if action.requires_document() && self.state.raw_data.is_empty() {
            events.push(CoreEvent::StatusMessage("No open document".to_string()));
            return events;
        }

        if matches!(
            action,
            AppAction::FindReferences | AppAction::OpenAddressRegionDialog
        ) && self.view.active_pane != ActivePane::Disassembly
        {
            events.push(CoreEvent::StatusMessage(
                "Action only available in Disassembly View".to_string(),
            ));
            return events;
        }

        let mut ctx = ActionContext {
            state: &mut self.state,
            view: &mut self.view,
            events: &mut events,
        };

        let handlers: [&dyn DomainActionHandler; 4] = [
            &FileActionHandler::new(),
            &DisassemblyActionHandler::new(),
            &DebugActionHandler::new(),
            &NavigationActionHandler::new(),
        ];

        let mut handled = false;
        for handler in handlers {
            match handler.handle_action(&action, &mut ctx) {
                Ok(true) => {
                    handled = true;
                    break;
                }
                Ok(false) => {}
                Err(err) => {
                    ctx.events
                        .push(CoreEvent::StatusMessage(format!("Error: {err}")));
                    handled = true;
                    break;
                }
            }
        }

        if !handled {
            ctx.events.push(CoreEvent::StatusMessage(format!(
                "Unhandled action: {action:?}"
            )));
        }

        events
    }

    /// Creates a [`ProjectSaveContext`] from the current application and view state.
    #[must_use]
    pub fn create_save_context(&self) -> ProjectSaveContext {
        navigation::create_save_context(&self.state, &self.view)
    }

    /// Returns the default filename stem from the loaded file path, if present.
    #[must_use]
    pub fn default_filename_stem(&self) -> Option<String> {
        self.state
            .file_path
            .as_ref()
            .and_then(|p| p.file_stem())
            .map(|s| s.to_string_lossy().into_owned())
    }
}

impl Default for Core {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{Addr, BlockType, Label, LabelKind, LabelType, Location};
    use crate::view_state::ActivePane;
    use std::collections::BTreeMap;

    #[test]
    fn test_handle_add_scope_default_label() {
        let mut core = Core::new();
        let origin = Addr(0x1000);
        let code_data = vec![0xEA, 0xEA, 0xEA, 0xEA]; // A few NOPs

        // Use state.load_binary which handles setup
        core.state
            .load_binary(origin, code_data)
            .expect("test binary should load");

        core.view.active_pane = ActivePane::Disassembly;
        core.view.cursor_index = 0; // Pointing to first instruction

        core.apply_action(AppAction::Scope);

        // Origin doesn't have a label by default, so it should generate "scope_1000"
        let label = core
            .state
            .labels
            .get(&Location::Offset(0))
            .expect("Expected label at start of scope");
        let first_label = label.first().expect("Expected at least one label");

        assert_eq!(first_label.name, format!("scope_{:04X}", origin.0));
        assert_eq!(first_label.kind, LabelKind::User);
        assert_eq!(first_label.label_type, LabelType::UserDefined);
    }

    #[test]
    fn test_handle_add_scope_overlapping() {
        let mut core = Core::new();
        let origin = Addr(0x1000);
        let code_data = vec![0xEA, 0xEA, 0xEA, 0xEA, 0xEA, 0xEA];

        core.state
            .load_binary(origin, code_data)
            .expect("test binary should load");

        core.state
            .annotations
            .update(Location::Offset(1), |e| e.scope = Some(2));

        core.view.active_pane = ActivePane::Disassembly;
        core.view.is_visual_mode = true;

        core.view.selection_start = Some(0);
        core.view.cursor_index = 2;
        let events = core.apply_action(AppAction::Scope);

        assert_eq!(
            core.state
                .annotations
                .iter()
                .filter(|(_, e)| e.scope.is_some())
                .count(),
            1
        );
        assert_eq!(
            core.state
                .annotations
                .get(Location::Offset(1))
                .and_then(|e| e.scope),
            Some(2)
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, CoreEvent::StatusMessage(msg) if msg.contains("overlaps")))
        );

        core.view.is_visual_mode = true;
        core.view.selection_start = Some(2);
        core.view.cursor_index = 4;
        let events = core.apply_action(AppAction::Scope);

        assert_eq!(
            core.state
                .annotations
                .iter()
                .filter(|(_, e)| e.scope.is_some())
                .count(),
            1
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, CoreEvent::StatusMessage(msg) if msg.contains("overlaps")))
        );

        core.view.is_visual_mode = true;
        core.view.selection_start = Some(3);
        core.view.cursor_index = 4;
        let events = core.apply_action(AppAction::Scope);

        assert_eq!(
            core.state
                .annotations
                .iter()
                .filter(|(_, e)| e.scope.is_some())
                .count(),
            2
        );
        assert_eq!(
            core.state
                .annotations
                .get(Location::Offset(3))
                .and_then(|e| e.scope),
            Some(4)
        );
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, CoreEvent::StatusMessage(msg) if msg.contains("overlaps")))
        );
    }

    #[test]
    fn test_apply_block_type_with_splitter_even_check() {
        let mut core = Core::new();
        let origin = Addr(0x1000);
        let data = vec![
            0x54, 0xA1, 0xDA, 0x19, 0x19, 0x19, // 6 bytes
            0x51, 0x9E, 0xD7, 0x19, 0x19, 0x19, // 6 bytes
        ];
        core.state
            .load_binary(origin, data)
            .expect("test binary should load");

        // Set block types to DataByte with 1 byte per line so they show up as 1 line per byte
        core.state.settings.bytes_per_line = 1;
        core.state.block_types = vec![BlockType::DataByte; 12];

        // Disassemble to populate disassembly vector
        core.state.disassemble();

        // Add splitter at $1006
        core.state.toggle_splitter(Addr(0x1006));

        // Re-disassemble to include splitter in disassembly vector
        core.state.disassemble();

        core.view.active_pane = ActivePane::Disassembly;
        core.view.is_visual_mode = true;

        core.view.selection_start = Some(0); // $1000
        core.view.cursor_index = 12; // $100B (last byte, line index 12 because of splitter at index 6)

        let events = core.apply_action(AppAction::SetLoHiAddress);

        // Verify that we did NOT get the error message and the conversion applied
        let has_error = events.iter().any(|e| match e {
            CoreEvent::StatusMessage(msg) => msg.contains("requires even number of bytes"),
            _ => false,
        });

        assert!(!has_error, "Expected no even byte error, but got one");
        assert!(
            core.state
                .block_types
                .iter()
                .all(|b| *b == BlockType::LoHiAddress),
            "Expected all 12 bytes to be converted to LoHiAddress"
        );
    }

    #[test]
    fn test_cycle_immediate_format() {
        use crate::state::types::ImmediateFormat;
        let mut core = Core::new();
        let origin = Addr(0x1000);
        let code_data = vec![0xA9, 0x05]; // LDA #$05

        core.state
            .load_binary(origin, code_data)
            .expect("test binary should load");

        core.view.active_pane = ActivePane::Disassembly;
        core.view.cursor_index = 0; // Pointing to the LDA instruction

        let origin_loc = Location::Offset(0);
        // Initial state: None (effectively Hex)
        assert_eq!(
            core.state
                .annotations
                .get(origin_loc)
                .and_then(|e| e.immediate_format),
            None
        );

        // Cycle forward
        core.apply_action(AppAction::NextImmediateFormat);
        assert_eq!(
            core.state
                .annotations
                .get(origin_loc)
                .and_then(|e| e.immediate_format),
            Some(ImmediateFormat::InvertedHex)
        );

        core.apply_action(AppAction::NextImmediateFormat);
        assert_eq!(
            core.state
                .annotations
                .get(origin_loc)
                .and_then(|e| e.immediate_format),
            Some(ImmediateFormat::Decimal)
        );

        core.apply_action(AppAction::NextImmediateFormat);
        assert_eq!(
            core.state
                .annotations
                .get(origin_loc)
                .and_then(|e| e.immediate_format),
            Some(ImmediateFormat::NegativeDecimal)
        );

        core.apply_action(AppAction::NextImmediateFormat);
        assert_eq!(
            core.state
                .annotations
                .get(origin_loc)
                .and_then(|e| e.immediate_format),
            Some(ImmediateFormat::Binary)
        );

        core.apply_action(AppAction::NextImmediateFormat);
        assert_eq!(
            core.state
                .annotations
                .get(origin_loc)
                .and_then(|e| e.immediate_format),
            Some(ImmediateFormat::InvertedBinary)
        );

        core.apply_action(AppAction::NextImmediateFormat);
        assert_eq!(
            core.state
                .annotations
                .get(origin_loc)
                .and_then(|e| e.immediate_format),
            Some(ImmediateFormat::Hex)
        );

        // Loop back to InvertedHex
        core.apply_action(AppAction::NextImmediateFormat);
        assert_eq!(
            core.state
                .annotations
                .get(origin_loc)
                .and_then(|e| e.immediate_format),
            Some(ImmediateFormat::InvertedHex)
        );

        // Test backward cycling from InvertedHex
        core.apply_action(AppAction::PreviousImmediateFormat);
        assert_eq!(
            core.state
                .annotations
                .get(origin_loc)
                .and_then(|e| e.immediate_format),
            Some(ImmediateFormat::Hex)
        );

        core.apply_action(AppAction::PreviousImmediateFormat);
        assert_eq!(
            core.state
                .annotations
                .get(origin_loc)
                .and_then(|e| e.immediate_format),
            Some(ImmediateFormat::InvertedBinary)
        );
    }

    #[test]
    fn test_handle_jump_unexplored() {
        use crate::state::types::BlockType;
        let mut core = Core::new();
        let origin = Addr(0x1000);
        let data = vec![0xEA; 10];
        core.state
            .load_binary(origin, data)
            .expect("test binary should load");

        // Pattern: C C U U C C U U C C (C=Code, U=Undefined)
        core.state.block_types = vec![
            BlockType::Code,
            BlockType::Code,
            BlockType::Undefined,
            BlockType::Undefined,
            BlockType::Code,
            BlockType::Code,
            BlockType::Undefined,
            BlockType::Undefined,
            BlockType::Code,
            BlockType::Code,
        ];

        core.state.disassemble();

        core.view.active_pane = ActivePane::Disassembly;

        // Start at beginning ($1000)
        core.view.cursor_index = 0;

        // Jump Next -> should go to $1002
        core.apply_action(AppAction::JumpNextUnexplored);
        assert_eq!(
            core.state.disassembly[core.view.cursor_index].address,
            Addr(0x1002)
        );

        // Jump Next -> should go to $1006
        core.apply_action(AppAction::JumpNextUnexplored);
        assert_eq!(
            core.state.disassembly[core.view.cursor_index].address,
            Addr(0x1006)
        );

        // Jump Next -> no more, should stay at $1006
        core.apply_action(AppAction::JumpNextUnexplored);
        assert_eq!(
            core.state.disassembly[core.view.cursor_index].address,
            Addr(0x1006)
        );

        // Jump Prev -> should go back to $1002
        core.apply_action(AppAction::JumpPrevUnexplored);
        assert_eq!(
            core.state.disassembly[core.view.cursor_index].address,
            Addr(0x1002)
        );

        // Jump Prev -> no more, should stay at $1002
        core.apply_action(AppAction::JumpPrevUnexplored);
        assert_eq!(
            core.state.disassembly[core.view.cursor_index].address,
            Addr(0x1002)
        );
    }

    #[test]
    fn test_analyze_preserves_cursor_on_external_label_definition() {
        use crate::state::project::Label;
        use crate::state::types::{BlockType, LabelKind, LabelType};

        let mut core = Core::new();
        core.state
            .load_binary(Addr(0x0801), vec![0xA9, 0x00, 0x85, 0x02, 0x60])
            .expect("test binary should load");
        core.state.block_types = vec![BlockType::Code; 5];

        // External label outside the loaded range
        core.state.labels.insert(
            Location::external_base(Addr(0xD020)),
            vec![Label {
                name: "VIC_BORDER".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::Field,
            }],
        );
        core.state.settings.all_labels = true;
        core.state.disassemble();

        // Find the line for VIC_BORDER
        let ext_idx = core
            .state
            .disassembly
            .iter()
            .position(|l| l.external_label_address == Some(Addr(0xD020)))
            .expect("Should have external label line for $D020");

        core.view.cursor_index = ext_idx;
        core.view.active_pane = ActivePane::Disassembly;

        // Run Analyze
        core.apply_action(AppAction::Analyze);

        // Cursor must land back on the VIC_BORDER definition line
        let line = &core.state.disassembly[core.view.cursor_index];
        assert_eq!(
            line.address,
            Addr(0xD020),
            "Definition line should carry the real label address"
        );
        assert_eq!(
            line.external_label_address,
            Some(Addr(0xD020)),
            "Cursor should stay on the external label definition after Analyze"
        );
    }

    /// Regression test: Ctrl+K (`ToggleCollapsedBlock`) on a `DataByte` block that
    /// has a splitter in the middle must collapse only the sub-block the cursor
    /// is in, not the entire merged block.  Previously `toggle_collapsed_block`
    /// used `compressed_blocks()` which ignores splitters.
    #[test]
    fn test_toggle_collapse_respects_splitter() {
        use crate::state::types::BlockType;

        let mut core = Core::new();
        // 10 data bytes at $1000–$1009
        core.state
            .load_binary(Addr(0x1000), vec![0x00; 10])
            .expect("test binary should load");
        core.state.block_types = vec![BlockType::DataByte; 10];

        // Splitter at $1005 → two virtual sub-blocks: $1000–$1004 and $1005–$1009
        core.state.toggle_splitter(Addr(0x1005));
        core.state.disassemble();

        // Place cursor on the first byte ($1000) and collapse
        core.view.active_pane = ActivePane::Disassembly;
        core.view.cursor_index = 0;

        let events = core.apply_action(AppAction::ToggleCollapsedBlock);
        assert!(
            events
                .iter()
                .any(|e| matches!(e, CoreEvent::StatusMessage(msg) if msg.contains("Collapsed"))),
            "Should emit 'Collapsed block' status"
        );

        // Only the first sub-block ($1000–$1004, offsets 0–4) should be collapsed
        assert_eq!(
            core.state.collapsed_blocks.len(),
            1,
            "Exactly one collapsed range expected"
        );
        assert_eq!(
            core.state.collapsed_blocks[0],
            (0, 4),
            "Collapsed range should be offsets 0–4 (the first sub-block)"
        );

        // The second sub-block ($1005–$1009) must still be fully visible in
        // the disassembly — look for a non-collapsed line at $1005.
        let has_1005 = core
            .state
            .disassembly
            .iter()
            .any(|l| l.address == Addr(0x1005) && !l.is_collapsed);
        assert!(
            has_1005,
            "Address $1005 should still be visible (not collapsed)"
        );
    }

    #[test]
    fn test_analyze_preserves_cursor_on_external_label_header() {
        use crate::state::project::Label;
        use crate::state::types::{BlockType, LabelKind, LabelType};

        let mut core = Core::new();
        core.state
            .load_binary(Addr(0x0801), vec![0xA9, 0x00, 0x60])
            .expect("test binary should load");
        core.state.block_types = vec![BlockType::Code; 3];

        // Add an external label so the header/separator lines are generated
        core.state.labels.insert(
            Location::external_base(Addr(0xD020)),
            vec![Label {
                name: "VIC_BORDER".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::Field,
            }],
        );
        core.state.settings.all_labels = true;
        core.state.disassemble();

        // Put cursor on the header line (the "; FIELDS" comment line, index 0)
        // Header lines have external_label_address == None and address == Addr::ZERO
        assert!(
            core.state.disassembly[0].external_label_address.is_none(),
            "First line should be a header"
        );
        core.view.cursor_index = 0;
        core.view.active_pane = ActivePane::Disassembly;

        core.apply_action(AppAction::Analyze);

        assert_eq!(
            core.view.cursor_index, 0,
            "Cursor should remain at header line after Analyze"
        );
    }

    #[test]
    fn test_preserve_cursor_various_actions() {
        use crate::state::types::{BlockType, EnumDefinition};
        use crate::view_state::ActivePane;

        let mut core = Core::new();
        // Load a small binary: 10 bytes
        core.state
            .load_binary(
                Addr(0x1000),
                vec![0xA9, 0x01, 0x8D, 0x20, 0xD0, 0xA9, 0x00, 0x8D, 0x21, 0xD0],
            )
            .expect("test binary should load");
        core.state.block_types = vec![BlockType::Code; 10];
        core.state.settings.all_labels = false;
        core.state.disassemble();

        // Find the index of line with address 0x1002 (STA $D020)
        let addr_1002 = Addr(0x1002);
        let idx = core
            .state
            .line_index_for_address(addr_1002)
            .expect("line index for $1002 should exist");
        core.view.cursor_index = idx;
        core.view.active_pane = ActivePane::Disassembly;

        // 1. Analyze
        core.apply_action(AppAction::Analyze);
        assert_eq!(
            core.state.disassembly[core.view.cursor_index].address, addr_1002,
            "Cursor should remain at 0x1002 after Analyze"
        );

        // 2. Add Enum Definition
        let enum_def = EnumDefinition {
            name: "MyEnum".to_string(),
            description: None,
            source_file: None,
            variants: BTreeMap::from([(1, "ONE".to_string())]),
        };
        core.apply_action(AppAction::ApplyEnumDefinition {
            name: "MyEnum".to_string(),
            definition: Some(enum_def),
            rename_from: None,
        });
        assert_eq!(
            core.state.disassembly[core.view.cursor_index].address, addr_1002,
            "Cursor should remain at 0x1002 after adding enum definition"
        );

        // 3. Apply Enum Usage
        core.apply_action(AppAction::ApplyEnumUsage {
            address: addr_1002,
            location: Location::Offset(2),
            enum_name: Some("MyEnum".to_string()),
        });
        assert_eq!(
            core.state.disassembly[core.view.cursor_index].address, addr_1002,
            "Cursor should remain at 0x1002 after applying enum usage"
        );

        // 4. Remove Enum Definition
        core.apply_action(AppAction::ApplyEnumDefinition {
            name: "MyEnum".to_string(),
            definition: None,
            rename_from: None,
        });
        assert_eq!(
            core.state.disassembly[core.view.cursor_index].address, addr_1002,
            "Cursor should remain at 0x1002 after removing enum definition"
        );

        // 5. Change Document Settings (all_labels = true) and Analyze
        core.state.settings.all_labels = true;
        // Need an external label to see effect
        core.state.labels.insert(
            Location::external_base(Addr(0xD020)),
            vec![Label {
                name: "VIC_BORDER".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::Field,
            }],
        );
        core.apply_action(AppAction::Analyze);
        assert_eq!(
            core.state.disassembly[core.view.cursor_index].address, addr_1002,
            "Cursor should remain at 0x1002 after Analyze with all_labels=true"
        );

        // 6. Undo/Redo
        core.apply_action(AppAction::Undo);
        assert_eq!(
            core.state.disassembly[core.view.cursor_index].address, addr_1002,
            "Cursor should remain at 0x1002 after Undo"
        );
        core.apply_action(AppAction::Redo);
        assert_eq!(
            core.state.disassembly[core.view.cursor_index].address, addr_1002,
            "Cursor should remain at 0x1002 after Redo"
        );
    }

    #[test]
    fn test_byte_action_from_hex_selection_converts_range_and_clears_selection() {
        let mut core = Core::new();
        core.state.set_origin(Addr(0x1000));
        core.state.raw_data = vec![0xEA; 5];
        core.state.block_types = vec![BlockType::Code; 5];
        core.state.disassemble();

        // Convert offset 1 through 3 to bytes via HexDump selection.
        core.view.active_pane = ActivePane::HexDump;
        core.view.hex_selection_start = Some(0);
        core.view.hex_selection_start_col = 1;
        core.view.hex_cursor_index = 0;
        core.view.hex_col_cursor = 3;
        core.apply_action(AppAction::Byte);

        assert_eq!(core.state.block_types[0], BlockType::Code);
        assert_eq!(core.state.block_types[1], BlockType::DataByte);
        assert_eq!(core.state.block_types[2], BlockType::DataByte);
        assert_eq!(core.state.block_types[3], BlockType::DataByte);
        assert_eq!(core.state.block_types[4], BlockType::Code);
        assert!(!core.view.has_any_selection());
    }

    /// Checks that `apply_block_type` converts a `Shift+Arrow` selection outside visual mode and
    /// clears `selection_start`.
    #[test]
    fn test_apply_block_type_shift_selection_without_visual_mode() {
        let mut core = Core::new();
        core.state
            .load_binary(Addr(0x1000), vec![0xEA; 6])
            .expect("test binary should load");
        core.state.block_types = vec![BlockType::Code; 6];
        core.state.disassemble();

        core.view.active_pane = ActivePane::Disassembly;
        core.view.is_visual_mode = false;
        core.view.selection_start = Some(0);
        core.view.cursor_index = 2;

        core.apply_action(AppAction::Byte);

        assert_eq!(
            &core.state.block_types[0..=2],
            &[
                BlockType::DataByte,
                BlockType::DataByte,
                BlockType::DataByte
            ]
        );
        assert_eq!(
            &core.state.block_types[3..6],
            &[BlockType::Code, BlockType::Code, BlockType::Code]
        );
        assert_eq!(core.view.selection_start, None);
        assert!(!core.view.is_visual_mode);
    }

    /// Verifies that when an address/word table conversion fails odd-byte validation,
    /// the user's active range selection (`selection_start`) is preserved rather than cleared.
    #[test]
    fn test_apply_block_type_preserves_selection_on_odd_byte_error() {
        use crate::state::types::BlockType;

        let mut core = Core::new();
        core.state
            .load_binary(Addr(0x1000), vec![0xEA; 3])
            .expect("test binary should load");
        core.state.block_types = vec![BlockType::Code; 3];
        core.state.disassemble();

        core.view.active_pane = ActivePane::Disassembly;
        core.view.is_visual_mode = false;
        core.view.selection_start = Some(0);
        core.view.cursor_index = 2;

        let events = core.apply_action(AppAction::SetLoHiAddress);

        assert!(
            events.iter().any(
                |e| matches!(e, CoreEvent::StatusMessage(msg) if msg.contains("requires even number of bytes"))
            ),
            "Expected odd byte validation error message, got: {events:?}"
        );
        assert_eq!(core.view.selection_start, Some(0));
    }

    /// Verifies that `handle_add_scope` creates a scope spanning a `Shift+Arrow` range selection
    /// even when persistent `Shift+V` visual mode is not active.
    #[test]
    fn test_handle_add_scope_shift_selection_without_visual_mode() {
        use crate::state::types::BlockType;

        let mut core = Core::new();
        core.state
            .load_binary(Addr(0x1000), vec![0xEA; 4])
            .expect("test binary should load");
        core.state.block_types = vec![BlockType::Code; 4];
        core.state.disassemble();

        core.view.active_pane = ActivePane::Disassembly;
        core.view.is_visual_mode = false;
        core.view.selection_start = Some(0);
        core.view.cursor_index = 2;

        core.apply_action(AppAction::Scope);

        assert_eq!(
            core.state
                .annotations
                .get(Location::Offset(0))
                .and_then(|e| e.scope),
            Some(2)
        );
        assert_eq!(core.view.selection_start, None);
        assert!(!core.view.is_visual_mode);
    }

    /// Verifies that `AppAction::ToggleCollapsedBlock` resolves the target block from
    /// `blocks_selected_index` when `ActivePane::Blocks` is focused.
    #[test]
    fn test_toggle_collapsed_block_from_blocks_pane() {
        use crate::state::types::BlockType;

        let mut core = Core::new();
        core.state
            .load_binary(Addr(0x1000), vec![0xEA; 4])
            .expect("test binary should load");
        core.state.block_types = vec![
            BlockType::Code,
            BlockType::Code,
            BlockType::DataByte,
            BlockType::DataByte,
        ];
        core.state.disassemble();

        core.view.active_pane = ActivePane::Blocks;
        core.view.cursor_index = 0;
        core.view.blocks_selected_index = Some(1);

        core.apply_action(AppAction::ToggleCollapsedBlock);
        assert_eq!(core.state.collapsed_blocks, vec![(2, 3)]);

        core.apply_action(AppAction::ToggleCollapsedBlock);
        assert!(core.state.collapsed_blocks.is_empty());
    }

    /// Verifies that `navigation_handler::perform_search` searches inside collapsed blocks
    /// via `search::search_collapsed_content` and lands on the collapsed block summary line.
    #[test]
    fn test_perform_search_matches_inside_collapsed_block() {
        use crate::state::types::BlockType;

        let mut core = Core::new();
        core.state
            .load_binary(Addr(0x1000), vec![0xEA, 0xA9, 0x42, 0x60])
            .expect("test binary should load");
        core.state.block_types = vec![BlockType::Code; 4];
        core.state.collapsed_blocks.push((1, 2));
        core.state.disassemble();

        core.view.active_pane = ActivePane::Disassembly;
        core.view.cursor_index = 0;
        core.view.last_search_query = "42".to_string();

        let events = core.apply_action(AppAction::FindNext);

        assert_eq!(core.view.cursor_index, 1);
        assert!(
            events.contains(&CoreEvent::StatusMessage("Found '42' (1/1)".to_string())),
            "Expected Found '42' (1/1) status message, got: {events:?}"
        );
    }
}
