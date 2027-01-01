//! Semantic actions that any frontend (TUI, GUI, Web, MCP) can produce, along with document,
//! destructive-check, and modal dialog-closure contracts.

use super::address_map::{AddressRegion, Location, RegionId, TargetSpace};
use super::app_state::{ScopeLabelUpdate, ScopeVarsUpdate};
use super::types::{Addr, CommentKind, EnumDefinition, OffsetSpan};
use crate::vice::state::BreakpointKind;
use crate::view_state::ActivePane;
use regenerator2000_unpacker::UnpackConfig;

/// Semantic application action produced by the UI or programmatic clients.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum AppAction {
    /// Exit the application.
    Exit,
    /// Open a binary or project file dialog.
    Open,
    /// Open the recent projects list dialog.
    OpenRecent,
    /// Save the active project to its current path.
    Save,
    /// Save the active project to a new path.
    SaveAs,
    /// Export the disassembly listing to the current `.asm` path.
    ExportAsm,
    /// Export the disassembly listing to a new `.asm` path.
    ExportAsmAs,
    /// Export the disassembly listing to the current `.html` path.
    ExportHtml,
    /// Export the disassembly listing to a new `.html` path.
    ExportHtmlAs,
    /// Verify byte-identical roundtrip assembly across installed cross-assemblers.
    VerifyExport,
    /// Undo the last applied command.
    Undo,
    /// Redo the last undone command.
    Redo,
    /// Mark the selected bytes as [`BlockType::Code`](super::types::BlockType::Code).
    Code,
    /// Run flow analysis from the current cursor address.
    DisassembleAddress,
    /// Create a lexical symbol scope over the selected range.
    Scope,
    /// Mark the selected bytes as [`BlockType::DataByte`](super::types::BlockType::DataByte).
    Byte,
    /// Mark the selected bytes as [`BlockType::DataWord`](super::types::BlockType::DataWord).
    Word,
    /// Mark the selected bytes as [`BlockType::Address`](super::types::BlockType::Address).
    Address,
    /// Mark the selected bytes as [`BlockType::PetsciiText`](super::types::BlockType::PetsciiText).
    PetsciiText,
    /// Mark the selected bytes as [`BlockType::ScreencodeText`](super::types::BlockType::ScreencodeText).
    ScreencodeText,
    /// Run full auto-analysis over the loaded binary.
    Analyze,
    /// Decode a Commodore BASIC tokenized program at the cursor or selection.
    DecodeBasic,
    /// Open the document settings dialog.
    DocumentSettings,
    /// Open the jump-to-address dialog.
    JumpToAddress,
    /// Open the jump-to-line dialog.
    JumpToLine,
    /// Jump to the operand target address of the current line.
    JumpToOperand,
    /// Jump to the next [`BlockType::Undefined`](super::types::BlockType::Undefined) block.
    JumpNextUnexplored,
    /// Jump to the previous [`BlockType::Undefined`](super::types::BlockType::Undefined) block.
    JumpPrevUnexplored,

    /// Pack the selected bytes as a paired low/high address table.
    PackLoHiAddress,
    /// Pack the selected bytes as a paired high/low address table.
    PackHiLoAddress,

    /// Mark the selected bytes as [`BlockType::LoHiAddress`](super::types::BlockType::LoHiAddress).
    SetLoHiAddress,
    /// Mark the selected bytes as [`BlockType::HiLoAddress`](super::types::BlockType::HiLoAddress).
    SetHiLoAddress,
    /// Mark the selected bytes as [`BlockType::LoHiWord`](super::types::BlockType::LoHiWord).
    SetLoHiWord,
    /// Mark the selected bytes as [`BlockType::HiLoWord`](super::types::BlockType::HiLoWord).
    SetHiLoWord,
    /// Mark the selected bytes as [`BlockType::ExternalFile`](super::types::BlockType::ExternalFile).
    SetExternalFile,
    /// Open the side comment editor for the current address.
    SideComment,
    /// Open the full-line comment editor for the current address.
    LineComment,
    /// Toggle the Hex Dump companion pane.
    ToggleHexDump,
    /// Toggle the Sprites companion pane.
    ToggleSpritesView,
    /// Open the About dialog.
    About,
    /// Open the bundled example files dialog.
    OpenExamples,
    /// Open the documentation viewer.
    OpenDocumentation,
    /// Open the change-origin dialog.
    ChangeOrigin,
    /// Open the keyboard shortcuts reference dialog.
    KeyboardShortcuts,
    /// Mark the selected bytes as [`BlockType::Undefined`](super::types::BlockType::Undefined).
    Undefined,
    /// Unpack the loaded binary with default unpacker settings.
    UnpackBinary,
    /// Unpack the loaded binary with a custom [`UnpackConfig`].
    UnpackBinaryWithConfig(UnpackConfig),
    /// Open the unpacker configuration dialog.
    UnpackDialog,
    /// Open the file information dialog.
    FileInfo,
    /// Open the global system settings dialog.
    SystemSettings,
    /// Start the background HTTP MCP server.
    StartMcpServer,
    /// Stop the background HTTP MCP server.
    StopMcpServer,
    /// Cycle the immediate operand format forward at the current address.
    NextImmediateFormat,
    /// Cycle the immediate operand format backward at the current address.
    PreviousImmediateFormat,
    /// Open the search dialog.
    Search,
    /// Jump to the next search match.
    FindNext,
    /// Jump to the previous search match.
    FindPrevious,
    /// Cycle the Hex Dump character encoding mode forward.
    HexdumpViewModeNext,
    /// Cycle the Hex Dump character encoding mode backward.
    HexdumpViewModePrev,
    /// Toggle multicolor rendering in the Sprites view.
    ToggleSpriteMulticolor,
    /// Toggle the Charset companion pane.
    ToggleCharsetView,
    /// Toggle multicolor rendering in the Charset view.
    ToggleCharsetMulticolor,
    /// Toggle the Bitmap companion pane.
    ToggleBitmapView,
    /// Toggle multicolor rendering in the Bitmap view.
    ToggleBitmapMulticolor,
    /// Toggle the Blocks companion pane.
    ToggleBlocksView,
    /// Collapse or expand the block at the current cursor position.
    ToggleCollapsedBlock,
    /// Insert or remove a manual block splitter at the current address.
    ToggleSplitter,
    /// Open the cross-references dialog for the current address.
    FindReferences,
    /// Navigate the disassembly view to the specified [`Addr`].
    NavigateToAddress(Addr),
    /// Jump the disassembly view to the specified canonical [`Location`].
    JumpToLocation(Location),
    /// Open the Address Region editor modal (`Shift+R`).
    OpenAddressRegionDialog,
    /// Add a new [`AddressRegion`] to [`AppState::address_map`](super::AppState::address_map).
    AddAddressRegion(AddressRegion),
    /// Update an existing [`AddressRegion`] in [`AppState::address_map`](super::AppState::address_map).
    UpdateAddressRegion(AddressRegion),
    /// Remove an [`AddressRegion`] by [`RegionId`].
    RemoveAddressRegion(RegionId),
    /// Set or clear the physical storage `pre_label` of an [`AddressRegion`].
    SetRegionPreLabel {
        /// Identifier of the target [`AddressRegion`].
        region_id: RegionId,
        /// Trimmed pre-label identifier, or `None` to clear it.
        pre_label: Option<String>,
    },
    /// Pin or clear the explicit [`TargetSpace`] on an ambiguous instruction/data site.
    SetTargetRegion {
        /// Canonical site [`Location`].
        site: Location,
        /// Target space pin, or `None` to clear.
        target: Option<TargetSpace>,
    },
    /// Open the label editor for the current address.
    SetLabel,
    /// Open the go-to-symbol dialog.
    GoToSymbol,
    /// Open the import VICE labels dialog.
    ImportViceLabels,
    /// Open the export VICE labels dialog.
    ExportViceLabels,
    /// Toggle a bookmark at the current address.
    ToggleBookmark,
    /// Open the bookmarks list dialog.
    ListBookmarks,
    /// Open the VICE live debugger connection dialog.
    ViceConnect,
    /// Connect the VICE live debugger to the specified `host:port` address.
    ViceConnectAddress(String),
    /// Disconnect from the active VICE live debugger session.
    ViceDisconnect,
    /// Single-step one instruction in the connected VICE emulator.
    ViceStep,
    /// Resume execution in the connected VICE emulator.
    ViceContinue,
    /// Step over the subroutine call at the current PC in VICE.
    ViceStepOver,
    /// Step out of the current subroutine in VICE.
    ViceStepOut,
    /// Run execution in VICE until PC reaches the cursor address.
    ViceRunToCursor,
    /// Toggle an execution breakpoint at the cursor address in VICE.
    ViceToggleBreakpoint,
    /// Open the VICE breakpoint dialog.
    ViceBreakpointDialog,
    /// Set an execution breakpoint at `address` in VICE.
    ViceSetBreakpointAt {
        /// Target breakpoint [`Addr`].
        address: Addr,
    },
    /// Open the VICE watchpoint dialog for the cursor address.
    ViceToggleWatchpoint,
    /// Set a memory watchpoint of `kind` at `address` in VICE.
    ViceSetWatchpoint {
        /// Target watchpoint [`Addr`].
        address: Addr,
        /// Watchpoint access trigger mode.
        kind: BreakpointKind,
    },
    /// Open the VICE memory dump address dialog.
    ViceMemoryDumpDialog,
    /// Set the base `address` for the live VICE memory dump view.
    ViceSetMemoryDumpAddress {
        /// Base memory dump [`Addr`].
        address: Addr,
    },
    /// Toggle the live VICE debugger companion pane.
    ToggleDebuggerView,
    /// Navigate back to the previous cursor position in navigation history.
    NavigateBack,
    /// Apply a user label `name` at `location` (`address`).
    ApplyLabel {
        /// Display [`Addr`] for status feedback.
        address: Addr,
        /// Canonical [`Location`] for the label.
        location: Location,
        /// New label name (an empty string removes the label).
        name: String,
        /// Whether the label is scoped locally (`LocalUserDefined`).
        is_local: bool,
    },
    /// Apply or clear an enum operand mapping at `location` (`address`).
    ApplyEnumUsage {
        /// Display instruction [`Addr`].
        address: Addr,
        /// Canonical instruction [`Location`].
        location: Location,
        /// Enum name to apply, or `None` to clear the enum mapping.
        enum_name: Option<String>,
    },
    /// Apply a side or line comment `text` of `kind` at `location` (`address`).
    ApplyComment {
        /// Display [`Addr`] for status feedback.
        address: Addr,
        /// Canonical [`Location`] for the comment.
        location: Location,
        /// Comment text (an empty string removes the comment).
        text: String,
        /// Whether this is a side comment or a full-line comment.
        kind: CommentKind,
    },
    /// Change the binary load origin to the specified [`Addr`].
    ApplyOrigin(Addr),
    /// Cycle keyboard focus to the next visible UI pane.
    CyclePane,
    /// Cancel the active selection or modal dialog.
    Cancel,
    /// Expand or shrink the boundary of the lexical scope at the cursor.
    NudgeScopeBoundary {
        /// When `true`, expand the boundary outward. When `false`, shrink it inward.
        expand: bool,
    },
    /// Update the bounds, start label, and/or scoped zero-page variables of an existing lexical scope atomically.
    UpdateScope {
        /// Existing inclusive start byte offset of the scope.
        old_start: usize,
        /// Updated inclusive start byte offset of the scope.
        new_start: usize,
        /// Updated inclusive end byte offset of the scope.
        new_end: usize,
        /// Start label change to apply alongside the boundary update.
        label_update: ScopeLabelUpdate,
        /// Scoped zero-page variable alias update to apply alongside the boundary update.
        vars_update: ScopeVarsUpdate,
    },
    /// Delete the lexical scope that encloses the current cursor address.
    RemoveScope,
    /// Add the external label target address to the per-project excluded set and re-analyze.
    ExcludeExternalAddress,
    /// Wrap a pre-approved action so core skips destructive confirmation checks.
    Confirmed(Box<AppAction>),
    /// Open the enum management dialog.
    ManageEnums,
    /// Open the apply-enum dialog for the current operand.
    ApplyEnumDialog,
    /// Create, update, rename, or delete a project-local enum definition.
    ApplyEnumDefinition {
        /// Target enum name.
        name: String,
        /// Updated [`EnumDefinition`], or `None` to delete the enum.
        definition: Option<EnumDefinition>,
        /// Previous enum name when renaming an existing enum.
        rename_from: Option<String>,
    },
    /// Create, update, rename, or delete a user-global enum definition.
    ApplyGlobalEnumDefinition {
        /// Target global enum name.
        name: String,
        /// Updated [`EnumDefinition`], or `None` to delete the enum.
        definition: Option<EnumDefinition>,
        /// Previous enum name when renaming an existing global enum.
        rename_from: Option<String>,
    },
    /// Open the symbolic offset expression editor (`o`) for the current operand, table entry,
    /// visual selection, or address.
    SymbolicOffsetDialog,
    /// Increment (`+` / `=`) or decrement (`-`) the symbolic offset displacement on the current
    /// operand, visual selection, or external equate.
    NudgeSymbolicOffset {
        /// Signed displacement delta (`+1` to increment, `-1` to decrement).
        delta: i16,
    },
    /// Apply or clear a Tier 1 (`operand_offset`) or Tier 2 (`address_offset`) symbolic offset expression.
    ///
    /// Modal frontends check submissions via
    /// [`validate_symbolic_offset_submission`](crate::action_handlers::disassembly_handler::validate_symbolic_offset_submission)
    /// before emitting this action because [`AppAction::closes_dialog`] returns `true` for it.
    ApplySymbolicOffset {
        /// Referencing instruction or table entry [`Addr`], when editing an operand site.
        site_address: Option<Addr>,
        /// Canonical referencing site [`Location`], when editing an operand site.
        site_location: Option<Location>,
        /// Primary effective target [`Addr`].
        target_address: Addr,
        /// Canonical effective target [`Location`], when unambiguous.
        target_location: Option<Location>,
        /// Optional inclusive `(start, end)` [`Addr`] range when applying across a selection.
        address_range: Option<(Addr, Addr)>,
        /// Optional inclusive [`OffsetSpan`] byte range when applying across a selection.
        offset_range: Option<OffsetSpan>,
        /// User-entered symbolic offset expression (empty or `"0"` clears the offset).
        input: String,
        /// When `true`, sets Tier 2 (`address_offset`) globally. When `false`, sets Tier 1 (`operand_offset`).
        is_global: bool,
        /// `true` when checking a 2-byte zero-page instruction operand (`base <= $00FF`).
        is_zero_page_mode: bool,
    },
}

impl AppAction {
    /// Returns `true` if this action requires a loaded binary document.
    #[must_use]
    pub fn requires_document(&self) -> bool {
        let action = match self {
            AppAction::Confirmed(a) => a.as_ref(),
            other => other,
        };
        !matches!(
            action,
            AppAction::Exit
                | AppAction::Open
                | AppAction::OpenRecent
                | AppAction::About
                | AppAction::OpenExamples
                | AppAction::OpenDocumentation
                | AppAction::KeyboardShortcuts
                | AppAction::SystemSettings
                | AppAction::StartMcpServer
                | AppAction::StopMcpServer
                | AppAction::Search
                | AppAction::ToggleDebuggerView
                | AppAction::ViceContinue
                | AppAction::ViceStepOver
                | AppAction::ViceStepOut
                | AppAction::ViceRunToCursor
                | AppAction::ViceToggleBreakpoint
                | AppAction::ViceBreakpointDialog
                | AppAction::ViceSetBreakpointAt { .. }
                | AppAction::ViceToggleWatchpoint
                | AppAction::ViceMemoryDumpDialog
        )
    }

    /// Returns `true` if this action is meaningful when `pane` holds input focus.
    #[must_use]
    pub fn is_available_in_pane(&self, pane: ActivePane) -> bool {
        let action = match self {
            AppAction::Confirmed(a) => a.as_ref(),
            other => other,
        };
        match action {
            AppAction::HexdumpViewModeNext | AppAction::HexdumpViewModePrev => {
                pane == ActivePane::HexDump
            }
            AppAction::ToggleSpriteMulticolor => pane == ActivePane::Sprites,
            AppAction::ToggleCharsetMulticolor => pane == ActivePane::Charset,
            AppAction::ToggleBitmapMulticolor => pane == ActivePane::Bitmap,
            AppAction::OpenAddressRegionDialog
            | AppAction::SetLabel
            | AppAction::SymbolicOffsetDialog
            | AppAction::NudgeSymbolicOffset { .. }
            | AppAction::FindReferences
            | AppAction::ToggleBookmark
            | AppAction::ApplyEnumDialog
            | AppAction::Scope
            | AppAction::SideComment
            | AppAction::LineComment
            | AppAction::DisassembleAddress
            | AppAction::DecodeBasic => pane == ActivePane::Disassembly,
            AppAction::ToggleSplitter | AppAction::ToggleCollapsedBlock => {
                matches!(pane, ActivePane::Disassembly | ActivePane::Blocks)
            }
            AppAction::JumpToOperand
            | AppAction::Code
            | AppAction::Byte
            | AppAction::Word
            | AppAction::Address
            | AppAction::PetsciiText
            | AppAction::ScreencodeText
            | AppAction::Undefined
            | AppAction::SetLoHiAddress
            | AppAction::SetHiLoAddress
            | AppAction::SetLoHiWord
            | AppAction::SetHiLoWord
            | AppAction::SetExternalFile => pane != ActivePane::Debugger,
            _ => true,
        }
    }

    /// Returns `true` if this action must check for unsaved changes before execution.
    #[must_use]
    pub fn is_destructive(&self) -> bool {
        // Confirmed actions already bypassed the check.
        if matches!(self, AppAction::Confirmed(_)) {
            return false;
        }

        matches!(
            self,
            AppAction::Exit
                | AppAction::Open
                | AppAction::OpenRecent
                | AppAction::UnpackBinary
                | AppAction::UnpackBinaryWithConfig(_)
        )
    }

    /// Returns `true` if this action closes its modal dialog and advances `UIState::dialog_queue`.
    #[must_use]
    pub fn closes_dialog(&self) -> bool {
        let action = match self {
            AppAction::Confirmed(a) => a.as_ref(),
            other => other,
        };

        matches!(
            action,
            AppAction::ViceConnectAddress(_)
                | AppAction::ViceSetWatchpoint { .. }
                | AppAction::ViceSetBreakpointAt { .. }
                | AppAction::ViceSetMemoryDumpAddress { .. }
                | AppAction::NavigateToAddress(_)
                | AppAction::JumpToLocation(_)
                | AppAction::AddAddressRegion(_)
                | AppAction::UpdateAddressRegion(_)
                | AppAction::RemoveAddressRegion(_)
                | AppAction::SetRegionPreLabel { .. }
                | AppAction::SetTargetRegion { .. }
                | AppAction::UpdateScope { .. }
                | AppAction::RemoveScope
                // `LabelDialog` and `SymbolicOffsetDialog` pre-validate user input on `Enter`
                // before emitting `ApplyLabel` / `ApplySymbolicOffset` so invalid expressions
                // keep the modal open rather than closing and prematurely draining `dialog_queue`.
                | AppAction::ApplyLabel { .. }
                | AppAction::ApplySymbolicOffset { .. }
                | AppAction::ApplyComment { .. }
                | AppAction::ApplyEnumUsage { .. }
                | AppAction::Search
                // Pressing `Enter` in `SearchDialog` dispatches `AppAction::FindNext` to execute
                // unified search in `Core`, which must also dismiss `SearchDialog` and promote
                // any queued dialog in `dialog_queue`.
                | AppAction::FindNext
                | AppAction::FindPrevious
                | AppAction::ImportViceLabels
                | AppAction::ExportViceLabels
                | AppAction::ExportAsm
                | AppAction::ExportAsmAs
                | AppAction::ExportHtml
                | AppAction::ExportHtmlAs
                | AppAction::Save
                | AppAction::SaveAs
                | AppAction::ChangeOrigin
                | AppAction::ApplyOrigin(_)
                | AppAction::Open
                | AppAction::OpenRecent
                | AppAction::UnpackBinary
                | AppAction::UnpackBinaryWithConfig(_)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_PANES: [ActivePane; 7] = [
        ActivePane::Disassembly,
        ActivePane::HexDump,
        ActivePane::Sprites,
        ActivePane::Charset,
        ActivePane::Bitmap,
        ActivePane::Blocks,
        ActivePane::Debugger,
    ];

    #[test]
    fn test_action_pane_availability_matrix() {
        let disasm_only = [
            AppAction::OpenAddressRegionDialog,
            AppAction::SetLabel,
            AppAction::SymbolicOffsetDialog,
            AppAction::NudgeSymbolicOffset { delta: 1 },
            AppAction::FindReferences,
            AppAction::ToggleBookmark,
            AppAction::ApplyEnumDialog,
            AppAction::Scope,
            AppAction::SideComment,
            AppAction::LineComment,
            AppAction::DisassembleAddress,
        ];
        for action in &disasm_only {
            for pane in ALL_PANES {
                assert_eq!(
                    action.is_available_in_pane(pane),
                    pane == ActivePane::Disassembly,
                    "{action:?} in {pane:?}"
                );
            }
        }

        for action in [AppAction::ToggleSplitter, AppAction::ToggleCollapsedBlock] {
            for pane in ALL_PANES {
                assert_eq!(
                    action.is_available_in_pane(pane),
                    matches!(pane, ActivePane::Disassembly | ActivePane::Blocks),
                    "{action:?} in {pane:?}"
                );
            }
        }

        let non_debugger = [
            AppAction::JumpToOperand,
            AppAction::Code,
            AppAction::Byte,
            AppAction::Word,
            AppAction::Address,
            AppAction::PetsciiText,
            AppAction::ScreencodeText,
            AppAction::Undefined,
            AppAction::SetLoHiAddress,
            AppAction::SetHiLoAddress,
            AppAction::SetLoHiWord,
            AppAction::SetHiLoWord,
            AppAction::SetExternalFile,
        ];
        for action in &non_debugger {
            for pane in ALL_PANES {
                assert_eq!(
                    action.is_available_in_pane(pane),
                    pane != ActivePane::Debugger,
                    "{action:?} in {pane:?}"
                );
            }
        }

        assert!(AppAction::HexdumpViewModeNext.is_available_in_pane(ActivePane::HexDump));
        assert!(!AppAction::HexdumpViewModeNext.is_available_in_pane(ActivePane::Disassembly));
        assert!(AppAction::ToggleSpriteMulticolor.is_available_in_pane(ActivePane::Sprites));
        assert!(AppAction::ToggleCharsetMulticolor.is_available_in_pane(ActivePane::Charset));
        assert!(AppAction::ToggleBitmapMulticolor.is_available_in_pane(ActivePane::Bitmap));
    }
}
