//! Central, UI-agnostic application state and core reverse-engineering domain model.
//!
//! This module defines [`AppState`], [`BlockItem`], and [`FileInfo`]. Both the TUI and MCP
//! server share [`AppState`] methods for operand extraction, [`SymbolicOffset`] parsing and
//! suggestion, label checking, and [`Command::Batch`] undo history.

use super::address_map::{
    AddressMap, AddressMapError, AddressRegion, ExternalSpace, Location, RegionId, RegionKind,
    ResolutionTarget, TargetSpace,
};
use super::annotations::{AddressEntry, AnnotationManager};
use super::project::Label;
use super::settings::DocumentSettings;
use super::types::{
    Addr, AddrSpan, AssetReload, BlockType, CachedArrow, CommentKind, EffectiveTarget,
    EnumDefinition, ImmediateFormat, LabelKind, LabelLocality, LabelType, OffsetAddressing,
    OffsetParentheses, OffsetRadix, OffsetSpan, OperandTargetSite, Reanalysis, SymbolicOffset,
    SymbolicOffsetBase, SymbolicOffsetSuggestion, SymbolicOffsetUpdate, TargetMachine, XRef,
};
use crate::analyzer;
use crate::assets::{self, KERNAL_FEATURE_ID};
use crate::commands::{Command, UndoStack};
use crate::config::SystemConfig;
use crate::cpu::AddressingMode;
use crate::disassembler::formatter::Formatter;
use crate::disassembler::symbols::{self, ScopeNameMap};
use crate::disassembler::{self, Disassembler, DisassemblyLine, DisassemblyLineKind};
use crate::error::CoreError;
use crate::navigation;
use crate::parser::cartridge::{self, HARDWARE_NMI_ADDR, ImportProfile};
use crate::utils;
use crate::vice::{ViceClient, ViceConnectionId, ViceState};
use regenerator2000_unpacker::basic;
use regenerator2000_unpacker::packers::{LoadedImage, PackerInfo, registry};
#[cfg(test)]
use std::cell::Cell;
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::env;
use std::mem;
use std::path::PathBuf;

#[cfg(test)]
thread_local! {
    static ANALYSIS_PASS_COUNT: Cell<usize> = const { Cell::new(0) };
}

/// An item displayed in the Blocks View side pane, produced by [`AppState::blocks_view_items`].
#[derive(Debug, Clone, PartialEq)]
pub enum BlockItem {
    /// Explicit [`AddressRegion`] header grouping subsequent blocks in the Blocks View.
    RegionHeader(AddressRegion),
    /// A contiguous memory region sharing a single [`BlockType`] and collapsed state.
    Block {
        /// Inclusive start [`Addr`] of the block (or physical address for `NonAddressable`).
        start: Addr,
        /// Inclusive end [`Addr`] of the block (or physical address for `NonAddressable`).
        end: Addr,
        /// Inclusive start byte offset in `raw_data`.
        file_start: usize,
        /// Inclusive end byte offset in `raw_data`.
        file_end: usize,
        /// Interpretation [`BlockType`] applied to the bytes in `file_start..=file_end`.
        type_: BlockType,
        /// Whether the block is currently collapsed into a single summary line in the disassembly view.
        collapsed: bool,
    },
    /// A lexical symbol scope spanning the inclusive range `file_start..=file_end`.
    Scope {
        /// Inclusive start [`Addr`] of the lexical scope.
        start: Addr,
        /// Inclusive end [`Addr`] of the lexical scope.
        end: Addr,
        /// Inclusive start byte offset in `raw_data`.
        file_start: usize,
        /// Inclusive end byte offset in `raw_data`.
        file_end: usize,
        /// Optional primary label name at `file_start`, if defined.
        name: Option<String>,
    },
}

/// Information about the currently loaded binary file.
#[derive(Debug, Clone, PartialEq)]
pub struct FileInfo {
    /// Start address (origin) in memory.
    pub start_addr: Addr,
    /// End address in memory (inclusive).
    pub end_addr: Addr,
    /// Size of raw data in bytes.
    pub size: usize,
    /// Entry point address, if detected.
    pub entry_point: Option<Addr>,
    /// Calculated Shannon entropy (0.0 to 8.0).
    pub entropy: f32,
    /// Whether the file is detected as packed.
    pub is_packed: bool,
    /// Name of the detected packer, if any.
    pub packer_name: Option<&'static str>,
}

/// Central, UI-agnostic state for a loaded binary and reverse-engineering project.
///
/// Both the TUI and MCP server consume and mutate `AppState` through shared methods
/// and undoable [`Command`]s.
pub struct AppState {
    /// Path to the source binary or disk/tape/cartridge image file, if loaded from disk.
    pub file_path: Option<PathBuf>,
    /// Path to the `.regen2000proj` project file, if saved or loaded.
    pub project_path: Option<PathBuf>,
    /// Last used destination path when exporting assembly source (`.asm`).
    pub export_asm_path: Option<PathBuf>,
    /// Last used destination path when exporting HTML disassembly (`.html`).
    pub export_html_path: Option<PathBuf>,
    /// Raw binary payload bytes loaded at [`AppState::origin`].
    pub raw_data: Vec<u8>,
    /// Cached decoded [`DisassemblyLine`]s produced by the most recent [`AppState::disassemble`] pass.
    pub disassembly: Vec<DisassemblyLine>,
    /// Cached control-flow branch/jump arrows aligned with [`AppState::disassembly`].
    pub cached_arrows: Vec<CachedArrow>,
    /// Stateless 6502 disassembler engine instance.
    pub disassembler: Disassembler,
    /// Address translation map holding `base_origin` and explicit [`AddressRegion`] overlays.
    pub address_map: AddressMap,
    /// Detected or user-configured entry point [`Addr`], if any.
    pub entry_point: Option<Addr>,
    /// Active cartridge or binary import layout profile (persisted in `.regen2000proj`).
    pub import_profile: ImportProfile,
    /// Cached Shannon entropy (`0.0..=8.0`) of [`AppState::raw_data`].
    pub entropy: Option<f32>,

    // Data Conversion State
    /// Per-byte [`BlockType`] classification parallel to [`AppState::raw_data`].
    pub block_types: Vec<BlockType>,
    /// Location-keyed map of user, auto-analyzed, and system [`Label`]s.
    pub labels: BTreeMap<Location, Vec<Label>>,
    /// Address-keyed map of feature-enabled platform system [`Label`]s from assets.
    pub system_labels: BTreeMap<Addr, Vec<Label>>,
    /// Per-document configuration settings (target [`System`](super::types::System), [`Assembler`](super::types::Assembler), etc.).
    pub settings: DocumentSettings,
    /// Sparse location-keyed annotations (comments, immediate formats, bookmarks, enums, target pins,
    /// Tier 1/Tier 2 symbolic offsets, and byte-offset lexical scopes).
    pub annotations: AnnotationManager,
    /// Cross-reference map from target [`Location`] to typed [`XRef`]s.
    pub cross_refs: BTreeMap<Location, Vec<XRef>>,

    // Enums State
    /// Project-local enum definitions keyed by enum name.
    pub enums: BTreeMap<String, EnumDefinition>,
    /// User global enum definitions loaded from user configuration.
    pub user_global_enums: BTreeMap<String, EnumDefinition>,
    /// Built-in platform enum definitions loaded from system assets.
    pub builtin_enums: BTreeMap<String, EnumDefinition>,

    /// Global system/application configuration.
    pub system_config: SystemConfig,

    /// Undo/redo command history stack.
    pub undo_stack: UndoStack,
    /// Undo stack pointer recorded at the last project save or load, used by [`AppState::is_dirty`].
    pub last_saved_pointer: usize,
    /// Snapshot of [`Self::settings`] recorded at the last project save or load, used by [`AppState::is_dirty`].
    pub last_saved_settings: DocumentSettings,
    /// Effective set of host addresses excluded from automatic label generation during analysis.
    pub excluded_addresses: HashSet<Addr>,
    /// Per-project user-defined excluded locations, always applied during analysis
    /// regardless of the `exclude_well_known_labels` document setting.
    pub user_excluded_addresses: BTreeSet<Location>,
    /// Inclusive `(start_offset, end_offset)` byte-offset ranges of collapsed blocks relative to [`AppState::origin`].
    pub collapsed_blocks: Vec<(usize, usize)>,
    /// Locations where manual block splitters (`{splitter}`) have been placed.
    pub splitters: BTreeSet<Location>,
    /// Last directory or file path used when importing VICE labels.
    pub last_import_labels_path: Option<PathBuf>,
    /// Last filename used when exporting VICE labels.
    pub last_export_labels_filename: Option<String>,
    /// Last filename used in the Save Project As dialog.
    pub last_save_as_filename: Option<String>,
    /// Last filename used in the Export ASM dialog.
    pub last_export_asm_filename: Option<String>,
    /// Last filename used in the Export HTML dialog.
    pub last_export_html_filename: Option<String>,
    /// Live VICE binary monitor debugger state (registers, breakpoints, memory snapshot).
    pub vice_state: ViceState,
    /// Active VICE binary monitor network client, if connected.
    pub vice_client: Option<ViceClient>,
    /// Whether an HTTP or stdio MCP server is currently attached to this session.
    pub mcp_server_running: bool,
}

impl Default for AppState {
    fn default() -> Self {
        Self::new()
    }
}

/// Undoable command and validated runtime address span returned by [`AppState::create_add_scope_command`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use]
pub struct AddScopeCommand {
    /// Undoable command creating the lexical scope (and any default scope label).
    pub command: Command,
    /// Resolved runtime start [`Addr`] of the scope.
    pub start_addr: Addr,
    /// Resolved runtime end [`Addr`] of the scope.
    pub end_addr: Addr,
}

/// Requested label update when editing an existing lexical scope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScopeLabelUpdate {
    /// Leave existing labels untouched (auto-generates `scope_XXXX` if moving to an unlabeled start offset).
    Unchanged,
    /// Set or clear (`None`) the global user label at the scope's start offset.
    Set(Option<String>),
}

/// Undoable command and validated runtime address span returned by [`AppState::create_update_scope_command`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use]
pub struct UpdateScopeCommand {
    /// Combined undoable command updating the scope range and/or label, or `None` when nothing changed.
    pub command: Option<Command>,
    /// Resolved runtime start [`Addr`] of the scope.
    pub start_addr: Addr,
    /// Resolved runtime end [`Addr`] of the scope.
    pub end_addr: Addr,
}

/// Controls which region references are pruned when updating or removing an [`AddressRegion`].
#[derive(Debug, Clone, Copy)]
struct RegionPruneFlags {
    pre_label: bool,
    target_pin: bool,
    isolated: bool,
}

impl AppState {
    /// Creates a new [`AppState`] with default document settings and a temporary configuration path.
    ///
    /// The temporary path ensures that tests never overwrite the user's configuration file.
    #[must_use]
    pub fn new() -> Self {
        // Use default config with a throwaway save path so that tests never
        // read or overwrite the real user config file.  Production code in
        // main.rs replaces system_config with SystemConfig::load() immediately
        // after construction, which resets config_path_override to None and
        // therefore uses the real config directory.
        let default_config = SystemConfig {
            config_path_override: Some(env::temp_dir().join("regenerator2000_test_config.json")),
            ..Default::default()
        };

        Self {
            file_path: None,
            project_path: None,
            export_asm_path: None,
            export_html_path: None,
            raw_data: Vec::new(),
            disassembly: Vec::new(),
            cached_arrows: Vec::new(),
            disassembler: Disassembler::new(),
            address_map: AddressMap::new(Addr::ZERO),
            entry_point: None,
            import_profile: ImportProfile::Standard,
            entropy: None,
            block_types: Vec::new(),
            labels: BTreeMap::new(),
            system_labels: BTreeMap::new(),
            settings: DocumentSettings::default(),
            annotations: AnnotationManager::default(),
            cross_refs: BTreeMap::new(),
            enums: BTreeMap::new(),
            user_global_enums: BTreeMap::new(),
            builtin_enums: BTreeMap::new(),
            system_config: default_config,
            undo_stack: UndoStack::new(),
            last_saved_pointer: 0,
            last_saved_settings: DocumentSettings::default(),
            excluded_addresses: HashSet::new(),
            user_excluded_addresses: BTreeSet::new(),
            collapsed_blocks: Vec::new(),
            splitters: BTreeSet::new(),
            last_import_labels_path: None,
            last_export_labels_filename: None,
            last_save_as_filename: None,
            last_export_asm_filename: None,
            last_export_html_filename: None,
            vice_state: ViceState::new(),
            vice_client: None,
            mcp_server_running: false,
        }
    }

    /// Attaches a connected [`ViceClient`] to this state.
    ///
    /// Sets [`ViceState`] to connected, resets registers and checkpoints, and preserves `dump_address`.
    /// Stores an empty baseline snapshot to highlight changed values.
    pub fn attach_vice_client(&mut self, client: ViceClient) {
        let dump_address = self.vice_state.dump_address;
        self.vice_client = Some(client);
        self.vice_state.connected = true;
        self.vice_state.reset_registers();
        self.vice_state.dump_address = dump_address;
        self.vice_state.previous = Some(self.vice_state.snapshot());
    }

    /// Closes the active [`ViceClient`] session and resets [`ViceState`] to disconnected.
    ///
    /// Clears `vice_client` to close the command channel and stop its background threads.
    pub fn disconnect_vice(&mut self) {
        self.vice_client = None;
        self.vice_state.connected = false;
        self.vice_state.reset_registers();
    }

    /// Returns `true` if this state holds an attached, connected [`ViceClient`].
    #[must_use]
    pub fn is_vice_connected(&self) -> bool {
        self.vice_client.is_some() && self.vice_state.connected
    }

    /// Returns `true` if the attached [`ViceClient`] has `connection_id`.
    #[must_use]
    pub fn is_active_vice_connection(&self, connection_id: ViceConnectionId) -> bool {
        self.vice_client
            .as_ref()
            .is_some_and(|client| client.connection_id() == connection_id)
    }

    /// Returns the base 16-bit load address (`base_origin`) of the binary.
    #[must_use]
    pub const fn origin(&self) -> Addr {
        self.address_map.base_origin
    }

    /// Sets the base 16-bit load address (`base_origin`) in [`AppState::address_map`].
    pub fn set_origin(&mut self, origin: Addr) {
        self.address_map.base_origin = origin;
    }

    /// Maps `addr` to an unmapped Base Space [`Location::Offset`] or [`ExternalSpace::Base`].
    ///
    /// Never maps into [`RegionKind::Relocated`] or [`RegionKind::NonAddressable`] offsets.
    #[must_use]
    pub fn base_location_for_addr(&self, addr: Addr) -> Location {
        if let Some(off) = self
            .address_map
            .base_addr_to_offset(addr, self.raw_data.len())
        {
            Location::Offset(off)
        } else {
            Location::external_base(addr)
        }
    }

    /// Maps `addr` to a [`Location`] relative to `base_origin` (Base Space fallback).
    #[must_use]
    pub fn addr_to_location_fallback(&self, addr: Addr) -> Location {
        self.address_map
            .addr_to_location_fallback(addr, self.raw_data.len())
    }

    /// Resolves a [`Location`] back to its 16-bit 6502 [`Addr`] if addressable.
    #[must_use]
    pub fn location_to_addr(&self, location: Location) -> Option<Addr> {
        self.address_map.location_to_addr(location)
    }

    /// Reloads platform system labels, comments, and excluded addresses for [`DocumentSettings::system`].
    ///
    /// Host system assets are mapped exclusively to unmapped Base Space (`Location::Offset` outside
    /// any [`AddressRegion`]) or [`ExternalSpace::Base`], never into `Relocated` regions,
    /// `NonAddressable` regions, or `ExternalSpace::Isolated(_)`.
    /// Preserves all user-defined labels and annotations.
    pub fn load_system_assets(&mut self) {
        // Clear existing system labels
        for labels in self.labels.values_mut() {
            labels.retain(|l| l.kind != LabelKind::System);
        }
        self.labels.retain(|_, v| !v.is_empty());

        // Load host excludes
        let excludes = assets::load_excludes(self.settings.system.as_str());

        if self.settings.exclude_well_known_labels {
            self.excluded_addresses = excludes.iter().map(|&a| Addr(a)).collect();
        } else {
            self.excluded_addresses.clear();
        }

        // Apply user-defined per-project excluded locations for Base Space and ExternalSpace::Base
        for &loc in &self.user_excluded_addresses {
            match loc {
                Location::Offset(off) => {
                    if self.address_map.region_at_offset(off).is_none() {
                        self.excluded_addresses
                            .insert(self.address_map.physical_addr(off));
                    }
                }
                Location::External {
                    addr,
                    space: ExternalSpace::Base,
                } => {
                    self.excluded_addresses.insert(addr);
                }
                Location::External {
                    space: ExternalSpace::Isolated(_),
                    ..
                }
                | Location::PreLabel(_) => {}
            }
        }

        // Always clear prior system comments so disabling a feature, switching systems,
        // or adding/removing a region never leaves stale ROM comments behind.
        let prev_comment_locs: Vec<Location> = self
            .annotations
            .iter()
            .filter(|(_, e)| e.system_comment.is_some())
            .map(|(loc, _)| loc)
            .collect();
        for loc in prev_comment_locs {
            self.annotations.update(loc, |e| e.system_comment = None);
        }

        if self.settings.show_system_comments {
            let skip_kernal_comments = self.settings.system.is_c64()
                && self.settings.enabled_features.get(KERNAL_FEATURE_ID) == Some(&false);
            let comments = assets::load_comments(self.settings.system.as_str());
            for (k, v) in comments {
                if skip_kernal_comments
                    && self.settings.system.is_in_kernal_rom(k)
                    && k < HARDWARE_NMI_ADDR
                {
                    continue;
                }
                let loc = self.base_location_for_addr(Addr(k));
                self.annotations.update(loc, |e| e.system_comment = Some(v));
            }
        }

        // Keep all feature-enabled platform labels in `system_labels` for Base Space analysis/lookup.
        let mut platform_labels = assets::load_labels(
            self.settings.system.as_str(),
            Some(&self.settings.enabled_features),
        );
        self.system_labels.clear();
        for entry in &platform_labels {
            self.system_labels
                .entry(Addr(entry.address))
                .or_default()
                .push(entry.label.clone());
        }

        if self.settings.exclude_well_known_labels {
            platform_labels.retain(|entry| !excludes.contains(&entry.address));
        }

        for entry in platform_labels {
            let loc = self.base_location_for_addr(Addr(entry.address));
            if self.user_excluded_addresses.contains(&loc) {
                continue;
            }
            self.labels.entry(loc).or_default().push(entry.label);
        }
    }

    /// Creates a syntax [`Formatter`] for [`DocumentSettings::assembler`].
    #[must_use]
    pub fn formatter(&self) -> Box<dyn Formatter> {
        Disassembler::create_formatter(self.settings.assembler)
    }

    /// Runs auto-analysis over the loaded binary and refreshes the disassembly.
    ///
    /// Applies [`Command::SetAnalysisData`] to update
    /// auto-generated labels and cross-references.
    pub fn perform_analysis(&mut self) -> AnalysisOutcome {
        #[cfg(test)]
        ANALYSIS_PASS_COUNT.with(|c| c.set(c.get().saturating_add(1)));

        let result = analyzer::analyze(self);
        let old_labels = self.labels.clone();
        let old_cross_refs = self.cross_refs.clone();

        let command = Command::SetAnalysisData {
            labels: result.labels,
            cross_refs: result.cross_refs,
            old_labels,
            old_cross_refs,
        };
        command.apply(self);
        self.disassemble();
        AnalysisOutcome {
            command,
            status_message: "Analysis Complete".to_string(),
        }
    }

    /// Applies `command`, re-runs static analysis via [`Self::perform_analysis`], and pushes
    /// one atomic [`Command::Batch`] onto [`Self::undo_stack`].
    pub fn apply_command_with_analysis(&mut self, command: Command) -> AnalysisOutcome {
        command.apply(self);
        let outcome = self.perform_analysis();
        let analysis_cmd = outcome.command.clone();
        self.push_command(Command::Batch(vec![command, analysis_cmd]));
        outcome
    }

    /// Applies `block_cmd`, runs a single static analysis pass when `auto_analyze` is enabled,
    /// rebuilds the disassembly, and pushes one atomic command onto [`Self::undo_stack`].
    pub fn apply_block_command_with_analysis(&mut self, block_cmd: Command) {
        if self.settings.auto_analyze {
            let old_labels = self.labels.clone();
            let old_cross_refs = self.cross_refs.clone();
            block_cmd.apply(self);

            #[cfg(test)]
            ANALYSIS_PASS_COUNT.with(|c| c.set(c.get().saturating_add(1)));

            let result = analyzer::analyze(self);
            self.labels = result.labels;
            self.cross_refs = result.cross_refs;

            let analysis_cmd = Command::SetAnalysisData {
                labels: self.labels.clone(),
                cross_refs: self.cross_refs.clone(),
                old_labels,
                old_cross_refs,
            };
            self.disassemble();
            self.push_command(Command::Batch(vec![block_cmd, analysis_cmd]));
        } else {
            block_cmd.apply(self);
            self.disassemble();
            self.push_command(block_cmd);
        }
    }

    /// Runs reachability flow analysis from `start_offset`, marks discovered ranges as
    /// [`BlockType::Code`], and applies them in a single batched undoable command.
    ///
    /// Returns the number of non-empty block ranges applied (`0` when no new code was found).
    pub fn flow_disassemble_from_offset(&mut self, start_offset: usize) -> usize {
        let ranges = analyzer::flow_analyze_from_offset(self, start_offset);
        let max_len = self.block_types.len();
        let mut commands = Vec::with_capacity(ranges.len());
        for range in ranges {
            let end = range.end.min(max_len);
            if range.start < end
                && let Some(slice) = self.block_types.get(range.start..end)
            {
                let old_types = slice.to_vec();
                commands.push(Command::SetBlockType {
                    range: range.start..end,
                    new_type: BlockType::Code,
                    old_types,
                });
            }
        }
        let count = commands.len();
        if count > 0 {
            self.apply_block_command_with_analysis(Command::Batch(commands));
        }
        count
    }

    /// Validates and builds an undoable [`Command`] creating a lexical scope over `start_off..=end_off`.
    ///
    /// Automatically creates a `scope_XXXX` label using the runtime address at `start_off` when no
    /// label is already attached there.
    ///
    /// # Errors
    ///
    /// Returns an error string when the range is inverted, out of bounds, inside a
    /// `NonAddressable` region, crosses a region boundary, overlaps an existing scope, or fails
    /// default label creation.
    pub fn create_add_scope_command(
        &self,
        start_off: usize,
        end_off: usize,
    ) -> Result<AddScopeCommand, String> {
        if start_off > end_off || end_off >= self.raw_data.len() {
            return Err("Scope offset range is invalid or exceeds binary length".to_string());
        }
        let Some(start_addr) = self.address_map.offset_to_addr(start_off) else {
            return Err("Cannot create scope inside a non-addressable region".to_string());
        };
        let Some(end_addr) = self.address_map.offset_to_addr(end_off) else {
            return Err("Cannot create scope inside a non-addressable region".to_string());
        };
        if end_off >= self.address_map.span_end_at(start_off, self.raw_data.len()) {
            return Err("Scopes cannot cross Address Region boundaries".to_string());
        }
        let overlaps = self
            .annotations
            .scopes()
            .iter()
            .any(|(&s, &e)| !(end_off < s || start_off > e));
        if overlaps {
            return Err("New scope overlaps with an existing scope".to_string());
        }

        let start_loc = Location::Offset(start_off);
        let mut commands = Vec::new();
        let has_label = self.labels.get(&start_loc).is_some_and(|v| !v.is_empty());
        if !has_label {
            let default_name = self.default_scope_label_name(start_off, start_addr);
            let cmd_label = self.create_set_user_label_command_at(
                start_loc,
                &default_name,
                LabelLocality::Global,
            )?;
            commands.push(cmd_label);
        }

        let old_end = self.annotations.get(start_loc).and_then(|e| e.scope);
        commands.push(Command::AddScope {
            start: start_off,
            end: end_off,
            old_end,
        });

        let command = if commands.len() == 1 {
            commands.remove(0)
        } else {
            Command::Batch(commands)
        };
        Ok(AddScopeCommand {
            command,
            start_addr,
            end_addr,
        })
    }

    /// Resolves a 16-bit runtime [`Addr`] to a byte offset within the same contiguous address
    /// space (either the same [`AddressRegion`] or the same Base Space gap) as `anchor_offset`.
    ///
    /// # Errors
    ///
    /// Returns an error string if `anchor_offset` lies in a `NonAddressable` region, if `addr`
    /// falls outside the enclosing region or Base Space binary range, or if resolving `addr` in
    /// Base Space would cross an [`AddressRegion`] boundary.
    pub fn resolve_addr_in_same_space(
        &self,
        anchor_offset: usize,
        addr: Addr,
    ) -> Result<usize, String> {
        if let Some(region) = self.address_map.region_at_offset(anchor_offset) {
            let RegionKind::Relocated { runtime_origin } = region.kind else {
                return Err("Cannot edit scope inside a non-addressable region".to_string());
            };
            if let Some(off) = region.addr_to_offset(addr) {
                return Ok(off);
            }
            let r_start = runtime_origin;
            let r_end = runtime_origin.wrapping_add(region.len().saturating_sub(1) as u16);
            return Err(format!(
                "Address ${:04X} is outside region R{} (${:04X}-${:04X})",
                addr.0, region.id.0, r_start.0, r_end.0
            ));
        }

        let base = self.address_map.base_origin;
        if let Some(off) = self
            .address_map
            .base_addr_to_offset(addr, self.raw_data.len())
        {
            let span = self
                .address_map
                .span_bounds_at(anchor_offset, self.raw_data.len());
            if !span.contains(&off) {
                return Err("Scopes cannot cross Address Region boundaries".to_string());
            }
            return Ok(off);
        }

        if usize::from(base.0) + self.raw_data.len() <= 0x10000 {
            if addr < base {
                return Err(format!(
                    "Address ${:04X} is before binary origin ${:04X}",
                    addr.0, base.0
                ));
            }
            let off = usize::from(addr.0 - base.0);
            if off >= self.raw_data.len() {
                return Err(format!("Address ${:04X} exceeds binary end", addr.0));
            }
            return Err("Scopes cannot cross Address Region boundaries".to_string());
        }

        Err(format!("Address ${:04X} is outside Base Space", addr.0))
    }

    /// Validates and builds an atomic undoable command updating the bounds and/or start label
    /// of the lexical scope currently starting at `old_start`.
    ///
    /// # Errors
    ///
    /// Returns an error string when `old_start` is not an active scope, the new offset range is
    /// inverted or out of bounds, the new span crosses an [`AddressRegion`] boundary or enters a
    /// `NonAddressable` region, overlaps another scope, or fails label validation.
    pub fn create_update_scope_command(
        &self,
        old_start: usize,
        new_start: usize,
        new_end: usize,
        label_update: &ScopeLabelUpdate,
    ) -> Result<UpdateScopeCommand, String> {
        let Some(&old_end) = self.annotations.scopes().get(&old_start) else {
            return Err("Scope no longer exists".to_string());
        };
        if new_start > new_end || new_end >= self.raw_data.len() {
            return Err("Scope offset range is invalid or exceeds binary length".to_string());
        }
        let span = self
            .address_map
            .span_bounds_at(old_start, self.raw_data.len());
        if !span.contains(&new_start) || !span.contains(&new_end) {
            return Err("Scopes cannot cross Address Region boundaries".to_string());
        }
        let Some(start_addr) = self.address_map.offset_to_addr(new_start) else {
            return Err("Cannot place scope inside a non-addressable region".to_string());
        };
        let Some(end_addr) = self.address_map.offset_to_addr(new_end) else {
            return Err("Cannot place scope inside a non-addressable region".to_string());
        };
        let overlaps = self
            .annotations
            .scopes()
            .iter()
            .any(|(&s, &e)| s != old_start && !(new_end < s || new_start > e));
        if overlaps {
            return Err("Updated scope overlaps with an existing scope".to_string());
        }

        let mut commands = Vec::new();
        if new_start == old_start && new_end != old_end {
            commands.push(Command::AddScope {
                start: old_start,
                end: new_end,
                old_end: Some(old_end),
            });
        } else if new_start != old_start {
            commands.push(Command::RemoveScope {
                start: old_start,
                old_end,
            });
            commands.push(Command::AddScope {
                start: new_start,
                end: new_end,
                old_end: None,
            });
        }

        let new_start_loc = Location::Offset(new_start);
        match label_update {
            ScopeLabelUpdate::Unchanged => {
                if new_start != old_start
                    && !self
                        .labels
                        .get(&new_start_loc)
                        .is_some_and(|v| !v.is_empty())
                {
                    let default_name = self.default_scope_label_name(new_start, start_addr);
                    let cmd_label = self.create_set_user_label_command_at(
                        new_start_loc,
                        &default_name,
                        LabelLocality::Global,
                    )?;
                    commands.push(cmd_label);
                }
            }
            ScopeLabelUpdate::Set(Some(name)) => {
                let cmd_label = self.create_set_user_label_command_at(
                    new_start_loc,
                    name,
                    LabelLocality::Global,
                )?;
                commands.push(cmd_label);
            }
            ScopeLabelUpdate::Set(None) => {
                if self
                    .labels
                    .get(&new_start_loc)
                    .is_some_and(|v| !v.is_empty())
                {
                    let cmd_label = self.create_set_user_label_command_at(
                        new_start_loc,
                        "",
                        LabelLocality::Global,
                    )?;
                    commands.push(cmd_label);
                }
            }
        }

        let command = match commands.len() {
            0 => None,
            1 => Some(commands.remove(0)),
            _ => Some(Command::Batch(commands)),
        };

        Ok(UpdateScopeCommand {
            command,
            start_addr,
            end_addr,
        })
    }

    /// Removes all auto-generated labels and cross-references, records an undoable
    /// [`Command::SetAnalysisData`], and refreshes the disassembly.
    pub fn clear_auto_analysis(&mut self) {
        let mut new_labels = self.labels.clone();
        for labels_vec in new_labels.values_mut() {
            labels_vec.retain(|l| l.kind != LabelKind::Auto);
        }
        new_labels.retain(|_, v| !v.is_empty());

        let command = Command::SetAnalysisData {
            labels: new_labels,
            cross_refs: BTreeMap::new(),
            old_labels: self.labels.clone(),
            old_cross_refs: self.cross_refs.clone(),
        };
        command.apply(self);
        self.push_command(command);
        self.disassemble();
    }

    /// Refreshes system assets, auto-analysis, and disassembly after a [`DocumentSettings`] change.
    pub fn apply_settings_change(&mut self, reload_assets: AssetReload, reanalyze: Reanalysis) {
        if reload_assets == AssetReload::Reload {
            self.load_system_assets();
        }
        if reanalyze == Reanalysis::Run && self.settings.auto_analyze {
            let outcome = self.perform_analysis();
            self.push_command(outcome.command);
        } else {
            self.disassemble();
        }
    }

    /// Returns the raw byte offset associated with `line`, if it corresponds to binary storage.
    #[must_use]
    pub fn line_offset(&self, line: &DisassemblyLine) -> Option<usize> {
        line.file_offset
    }

    /// Returns `true` when `line` belongs to a [`RegionKind::NonAddressable`] span.
    #[must_use]
    pub fn is_line_non_addressable(&self, line: &DisassemblyLine) -> bool {
        line.file_offset
            .is_some_and(|off| self.address_map.offset_to_addr(off).is_none())
    }

    /// Returns the canonical [`Location`] for `line`, preserving region and isolated-external identity.
    #[must_use]
    pub fn line_location(&self, line: &DisassemblyLine) -> Location {
        if let DisassemblyLineKind::PreLabel(rid) = line.kind {
            return Location::PreLabel(rid);
        }
        if let Some(off) = line.file_offset {
            return Location::Offset(off);
        }
        let ext_addr = line.external_label_address.or_else(|| {
            matches!(line.kind, DisassemblyLineKind::ExternalEquate(_)).then_some(line.address)
        });
        if let Some(addr) = ext_addr {
            // `ExternalFile` preamble equates belong to the `Location::Offset` of that block
            // rather than an external/isolated address space.
            let internal_off = match line.region_id {
                Some(rid) => self
                    .address_map
                    .region_by_id(rid)
                    .and_then(|r| r.addr_to_offset(addr)),
                None => self
                    .address_map
                    .base_addr_to_offset(addr, self.raw_data.len()),
            };
            if let Some(off) = internal_off
                && self.block_types.get(off) == Some(&BlockType::ExternalFile)
            {
                return Location::Offset(off);
            }
            return Location::External {
                addr,
                space: line
                    .region_id
                    .map_or(ExternalSpace::Base, ExternalSpace::Isolated),
            };
        }
        self.addr_to_location_fallback(line.address)
    }

    /// Returns the starting byte offset of a lexical scope if disassembly row `index` is its
    /// dedicated opening header line (`.block`, `.proc`, or `{`).
    #[must_use]
    pub fn scope_start_header_offset(&self, index: usize) -> Option<usize> {
        let line = self.disassembly.get(index)?;
        if line.file_offset.is_some()
            || line.is_splitter()
            || line.external_label_address.is_some()
            || matches!(
                line.kind,
                DisassemblyLineKind::RegionStart(_)
                    | DisassemblyLineKind::RegionEnd(_)
                    | DisassemblyLineKind::PreLabel(_)
                    | DisassemblyLineKind::HeaderComment
                    | DisassemblyLineKind::ExternalEquate(_)
                    | DisassemblyLineKind::EnumDefinition
            )
        {
            return None;
        }
        let (_, start_mnemonic, _) = self.formatter().format_scope_start(None)?;
        if line.mnemonic != start_mnemonic {
            return None;
        }
        self.disassembly
            .get(index + 1)
            .and_then(|next| next.file_offset)
            .filter(|offset| self.annotations.scopes().contains_key(offset))
    }

    /// Resolves the scope start offset if disassembly row `index` is a lexical scope header,
    /// footer, or boundary line (ignoring [`AddressRegion`] delimiters).
    #[must_use]
    pub fn scope_for_disassembly_index(&self, index: usize) -> Option<usize> {
        let line = self.disassembly.get(index)?;
        if line.is_splitter()
            || line.external_label_address.is_some()
            || matches!(
                line.kind,
                DisassemblyLineKind::RegionStart(_)
                    | DisassemblyLineKind::RegionEnd(_)
                    | DisassemblyLineKind::PreLabel(_)
                    | DisassemblyLineKind::HeaderComment
                    | DisassemblyLineKind::ExternalEquate(_)
            )
        {
            return None;
        }
        if let Some(range) = navigation::line_byte_offset_range(self, line) {
            let line_start = range.start;
            let line_end = range.end.saturating_sub(1);
            return self
                .annotations
                .scopes()
                .iter()
                .find(|&(&start, &end)| {
                    (line_start..=line_end).contains(&start)
                        || (line_start..=line_end).contains(&end)
                })
                .map(|(&start, _)| start);
        }

        if let Some(start) = self.scope_start_header_offset(index) {
            return Some(start);
        }

        if self
            .formatter()
            .format_scope_end()
            .is_some_and(|m| m == line.mnemonic)
        {
            return index
                .checked_sub(1)
                .and_then(|prev| self.disassembly.get(prev))
                .and_then(|prev| prev.file_offset)
                .and_then(|off| self.enclosing_scope_for_offset(off))
                .map(|span| span.start);
        }
        None
    }

    /// Builds the chronological mutation commands to set [`ImmediateFormat`] at `loc`
    /// while preserving or clearing Tier 1 `operand_offset` coherently.
    #[must_use]
    pub fn build_set_immediate_format_commands_at(
        &self,
        loc: Location,
        new_format: Option<ImmediateFormat>,
        explicit_offset: Option<Option<SymbolicOffset>>,
    ) -> Vec<Command> {
        let old_format = self.annotations.get(loc).and_then(|e| e.immediate_format);
        let old_offset = self.annotations.get(loc).and_then(|e| e.operand_offset);

        let candidate_offset = explicit_offset.unwrap_or(old_offset);
        let normalized_offset = match new_format {
            Some(ImmediateFormat::LowByte(target) | ImmediateFormat::HighByte(target)) => {
                candidate_offset.filter(|sym| sym.matches_target(target, &self.address_map))
            }
            _ => None,
        };

        let mut cmds = Vec::with_capacity(2);
        cmds.push(Command::SetImmediateFormat {
            location: loc,
            new_format,
            old_format,
        });
        if old_offset != normalized_offset {
            cmds.push(Command::SetOperandOffset {
                location: loc,
                new_offset: normalized_offset,
                old_offset,
            });
        }
        cmds
    }

    /// Sets the [`ImmediateFormat`] at `loc` and clears any non-matching Tier 1 `operand_offset`.
    ///
    /// Runs auto-analysis when enabled and pushes an undoable [`Command::Batch`].
    pub fn apply_immediate_format_at(
        &mut self,
        loc: Location,
        new_format: Option<ImmediateFormat>,
    ) {
        let batch = self.build_set_immediate_format_commands_at(loc, new_format, None);
        for cmd in &batch {
            cmd.apply(self);
        }
        self.finalize_symbolic_mutation_batch(batch);
    }

    /// Sets the [`ImmediateFormat`] at `address` and clears any non-matching Tier 1 `operand_offset`.
    ///
    /// Runs auto-analysis when enabled and pushes an undoable [`Command::Batch`].
    pub fn apply_immediate_format(&mut self, address: Addr, new_format: Option<ImmediateFormat>) {
        let loc = self.addr_to_location_fallback(address);
        self.apply_immediate_format_at(loc, new_format);
    }

    /// Sets both the [`ImmediateFormat`] and an optional Tier 1 [`SymbolicOffset`] at `loc`
    /// in a single chronological undoable [`Command::Batch`].
    pub fn apply_immediate_format_with_offset_at(
        &mut self,
        loc: Location,
        new_format: Option<ImmediateFormat>,
        new_offset: Option<SymbolicOffset>,
    ) {
        let batch = self.build_set_immediate_format_commands_at(loc, new_format, Some(new_offset));
        for cmd in &batch {
            cmd.apply(self);
        }
        self.finalize_symbolic_mutation_batch(batch);
    }

    /// Sets both the [`ImmediateFormat`] and an optional Tier 1 [`SymbolicOffset`] at `address`
    /// in a single chronological undoable [`Command::Batch`].
    pub fn apply_immediate_format_with_offset(
        &mut self,
        address: Addr,
        new_format: Option<ImmediateFormat>,
        new_offset: Option<SymbolicOffset>,
    ) {
        let loc = self.addr_to_location_fallback(address);
        self.apply_immediate_format_with_offset_at(loc, new_format, new_offset);
    }

    /// Sets or removes a bookmark at `address` and records [`Command::SetBookmark`] on the undo stack.
    pub fn set_bookmark(&mut self, address: Addr, new_name: Option<String>) {
        let loc = self.addr_to_location_fallback(address);
        self.set_bookmark_at(loc, new_name);
    }

    /// Sets or removes a bookmark at `location` and records [`Command::SetBookmark`] on the undo stack.
    pub fn set_bookmark_at(&mut self, location: Location, new_name: Option<String>) {
        let old_name = self
            .annotations
            .get(location)
            .and_then(|e| e.bookmark.clone());
        let command = Command::SetBookmark {
            location,
            new_name,
            old_name,
        };
        command.apply(self);
        self.push_command(command);
    }

    #[cfg(test)]
    pub(crate) fn reset_analysis_pass_count() {
        ANALYSIS_PASS_COUNT.with(|c| c.set(0));
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn analysis_pass_count() -> usize {
        ANALYSIS_PASS_COUNT.with(Cell::get)
    }

    #[cfg(test)]
    pub(crate) fn insert_user_labels(&mut self, entries: &[(u16, &str)]) {
        for &(addr, name) in entries {
            let loc = self.addr_to_location_fallback(Addr(addr));
            self.labels.insert(
                loc,
                vec![Label {
                    name: name.to_string(),
                    kind: LabelKind::User,
                    label_type: LabelType::UserDefined,
                }],
            );
        }
    }

    #[cfg(test)]
    pub(crate) fn insert_typed_user_labels(&mut self, entries: &[(u16, &str, LabelType)]) {
        for &(addr, name, label_type) in entries {
            let loc = self.addr_to_location_fallback(Addr(addr));
            self.labels.insert(
                loc,
                vec![Label {
                    name: name.to_string(),
                    kind: LabelKind::User,
                    label_type,
                }],
            );
        }
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn build_64k_symbolic_offset_fixture() -> Self {
        let mut state = Self::new();
        state.set_origin(Addr::ZERO);
        state.raw_data = vec![0xEA; 65536];
        state.block_types = vec![BlockType::Code; 65536];
        state.block_types[0x4000..0x4200].fill(BlockType::LoHiAddress);
        state.block_types[0x6000..0x6200].fill(BlockType::DataByte);
        for pair_idx in 0..256u16 {
            let rts_target = 0x8000u16 + pair_idx * 16 - 1;
            state.raw_data[0x4000 + usize::from(pair_idx)] = (rts_target & 0xFF) as u8;
            state.raw_data[0x4100 + usize::from(pair_idx)] = (rts_target >> 8) as u8;
        }
        for i in 0..4000u16 {
            let addr = Addr(0x0800u16.wrapping_add(i.wrapping_mul(15)));
            let loc = state.addr_to_location_fallback(addr);
            state.labels.entry(loc).or_default().push(Label {
                name: format!("sym_{i:04}"),
                kind: if i % 3 == 0 {
                    LabelKind::User
                } else {
                    LabelKind::Auto
                },
                label_type: LabelType::UserDefined,
            });
        }
        state.insert_user_labels(&[(0x6000, "big_struct")]);
        for s_idx in 0..150usize {
            let start_off = 0x1000 + s_idx * 0x0030;
            let end_off = start_off + 0x0020;
            state
                .annotations
                .update(Location::Offset(start_off), |e| e.scope = Some(end_off));
        }
        state
    }

    /// Undoes the most recent command on [`AppState::undo_stack`] and returns a status message.
    pub fn undo_last_command(&mut self) -> String {
        let mut stack = mem::take(&mut self.undo_stack);
        let msg = if let Some(msg) = stack.undo(self) {
            msg
        } else {
            "Nothing to undo".to_string()
        };
        self.undo_stack = stack;
        msg
    }

    /// Redoes the most recently undone command on [`AppState::undo_stack`] and returns a status message.
    pub fn redo_last_command(&mut self) -> String {
        let mut stack = mem::take(&mut self.undo_stack);
        let msg = if let Some(msg) = stack.redo(self) {
            msg
        } else {
            "Nothing to redo".to_string()
        };
        self.undo_stack = stack;
        msg
    }

    /// Returns `true` if `addr` lies outside the loaded Base Space range (`origin..origin + raw_data.len()`).
    #[must_use]
    pub fn is_external(&self, addr: Addr) -> bool {
        addr.offset_from(self.origin()) >= self.raw_data.len()
    }

    /// Returns `true` if the project has unsaved modifications since the last save or load.
    #[must_use]
    pub fn is_dirty(&self) -> bool {
        self.undo_stack.pointer() != self.last_saved_pointer
            || self.settings != self.last_saved_settings
    }

    /// Marks the current document state and settings as clean at the current undo stack pointer.
    pub fn mark_clean(&mut self) {
        self.last_saved_pointer = self.undo_stack.pointer();
        self.last_saved_settings = self.settings.clone();
    }

    /// Returns the cached entropy value of the binary, or calculates it from raw data if not cached.
    #[must_use]
    pub fn entropy(&self) -> f32 {
        self.entropy
            .unwrap_or_else(|| utils::calculate_entropy(&self.raw_data))
    }

    /// Returns summary information and metadata about the loaded binary.
    #[must_use]
    pub fn file_info(&self) -> FileInfo {
        let size = self.raw_data.len();
        if size == 0 {
            let start_addr = if self.origin() == Addr::ZERO {
                Addr(self.settings.system.default_basic_start())
            } else {
                self.origin()
            };
            return FileInfo {
                start_addr,
                end_addr: start_addr,
                size: 0,
                entry_point: self.entry_point,
                entropy: self.entropy(),
                is_packed: false,
                packer_name: None,
            };
        }

        let start_addr = self.origin();
        let end_addr = start_addr.wrapping_add(size.saturating_sub(1) as u16);

        let mut mem = vec![0u8; 0x10000];
        let load_start = start_addr.0 as usize;
        let load_end = load_start.saturating_add(size).min(0x10000);
        if load_start < 0x10000 {
            let copy_len = load_end - load_start;
            mem[load_start..load_end].copy_from_slice(&self.raw_data[..copy_len]);
        }

        let load_end_inclusive = (load_start
            .saturating_add(size)
            .min(0x10000)
            .saturating_sub(1)) as u16;
        let image = LoadedImage::new(
            &mem,
            start_addr.0,
            load_end_inclusive,
            TargetMachine::from(&self.settings.system),
        );
        let sig_match = registry::detect(&image);

        let (is_packed, packer_name, entry_point) = if let Some(ref m) = sig_match {
            let info = PackerInfo::resolve(&image, m);
            (
                true,
                Some(info.name),
                info.entry_point.map(Addr).or(self.entry_point),
            )
        } else {
            let sys_ep = self
                .entry_point
                .or_else(|| {
                    basic::find_sys_address(&mem, usize::from(start_addr.0), None, None).map(Addr)
                })
                .or_else(|| {
                    cartridge::detect_at_origin_for_system(
                        &self.raw_data,
                        self.origin(),
                        Some(&self.settings.system),
                    )
                    .entry_point
                });
            (false, None, sys_ep)
        };

        let entropy = self.entropy();

        FileInfo {
            start_addr,
            end_addr,
            size,
            entry_point,
            entropy,
            is_packed,
            packer_name,
        }
    }

    /// Returns `true` if `offset` is a manual splitter or a lexical scope boundary.
    #[must_use]
    pub fn is_virtual_splitter_at_offset(&self, offset: usize) -> bool {
        if self.splitters.is_empty() && self.annotations.scopes().is_empty() {
            return false;
        }
        self.splitters.contains(&Location::Offset(offset))
            || self.annotations.is_scope_start(offset)
            || (self.annotations.is_scope_end(offset)
                && offset
                    > self
                        .address_map
                        .span_bounds_at(offset, self.raw_data.len())
                        .start)
    }

    /// Returns `true` if `addr` is a manual splitter or a lexical scope boundary in Base Space.
    #[must_use]
    pub fn is_virtual_splitter(&self, addr: Addr) -> bool {
        if self.splitters.is_empty() && self.annotations.scopes().is_empty() {
            return false;
        }
        let loc = self.addr_to_location_fallback(addr);
        if self.splitters.contains(&loc) {
            return true;
        }
        if let Location::Offset(off) = loc {
            return self.annotations.is_scope_start(off) || self.annotations.is_scope_end(off);
        }
        false
    }

    /// Pushes an applied [`Command`] onto [`AppState::undo_stack`].
    ///
    /// Invalidates [`AppState::last_saved_pointer`] if the undo history was rewound past or
    /// evicted beyond the saved state.
    pub fn push_command(&mut self, command: Command) {
        if self.undo_stack.pointer() < self.last_saved_pointer {
            self.last_saved_pointer = usize::MAX;
        }
        let evicted = self.undo_stack.push(command);
        if evicted > 0 && self.last_saved_pointer != usize::MAX {
            self.last_saved_pointer = self
                .last_saved_pointer
                .checked_sub(evicted)
                .unwrap_or(usize::MAX);
        }
    }

    /// Normalizes and checks a plain [`LabelKind::User`] identifier at `location`.
    pub(super) fn normalize_and_validate_plain_user_label_at<'a>(
        &self,
        location: Location,
        name: &'a str,
        locality: LabelLocality,
    ) -> Result<Option<&'a str>, String> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }

        let normalized = if locality.is_local() {
            trimmed.strip_prefix(['_', '.', '@']).unwrap_or(trimmed)
        } else {
            trimmed
        };

        let mut chars = normalized.chars();
        let is_valid_ident = chars
            .next()
            .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
            && chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !is_valid_ident {
            return Err(format!(
                "Invalid label name '{trimmed}' (must start with a letter or '_' and contain only ASCII letters, digits, or '_')"
            ));
        }

        let exists_in_labels = self.labels.iter().any(|(loc, label_vec)| {
            *loc != location
                && label_vec
                    .iter()
                    .any(|l| l.name == normalized || l.name == trimmed)
        });
        if exists_in_labels {
            return Err(format!("Label '{normalized}' already exists"));
        }

        let exists_in_pre_labels = self.address_map.regions().iter().any(|r| {
            self.effective_pre_label(r.id)
                .is_some_and(|pl| pl == normalized || pl == trimmed)
        });
        if exists_in_pre_labels {
            return Err(format!("Label '{normalized}' already exists"));
        }

        Ok(Some(normalized))
    }

    /// Creates a [`SetLabel`](Command::SetLabel) command for a user label at `location`.
    ///
    /// # Errors
    ///
    /// Returns an error message when `name` has invalid assembler identifier syntax or collides
    /// with an existing label or region `pre_label`.
    pub fn create_set_user_label_command_at(
        &self,
        location: Location,
        name: &str,
        locality: LabelLocality,
    ) -> Result<Command, String> {
        let old_label = self.labels.get(&location).cloned();
        let Some(label_name) =
            self.normalize_and_validate_plain_user_label_at(location, name, locality)?
        else {
            return Ok(Command::SetLabel {
                location,
                new_label: None,
                old_label,
            });
        };

        let mut new_label_vec = old_label.clone().unwrap_or_default();

        let inherited_type = new_label_vec
            .first()
            .map(|l| l.label_type)
            .unwrap_or(LabelType::UserDefined);

        let new_label_entry = Label {
            name: label_name.to_string(),
            kind: LabelKind::User,
            label_type: if locality.is_local() {
                LabelType::LocalUserDefined
            } else {
                inherited_type
            },
        };

        if new_label_vec.is_empty() {
            new_label_vec.push(new_label_entry);
        } else {
            new_label_vec[0] = new_label_entry;
        }

        Ok(Command::SetLabel {
            location,
            new_label: Some(new_label_vec),
            old_label,
        })
    }

    /// Creates a [`SetLabel`](Command::SetLabel) command for a user label at `address`.
    ///
    /// # Errors
    ///
    /// Returns an error message when `name` has invalid assembler identifier syntax or collides
    /// with an existing label or region `pre_label`.
    pub fn create_set_user_label_command(
        &self,
        address: Addr,
        name: &str,
        locality: LabelLocality,
    ) -> Result<Command, String> {
        let loc = self.addr_to_location_fallback(address);
        self.create_set_user_label_command_at(loc, name, locality)
    }

    /// Validates whether `site` may be pinned to `target` without violating region isolation or addressability.
    ///
    /// Clearing a pin (`target == None`) is always permitted on in-binary byte offsets.
    ///
    /// # Errors
    ///
    /// Returns an error message when `site` is not a binary byte offset, when `site` or `target`
    /// belongs to a [`RegionKind::NonAddressable`] region, when `target` names an unknown
    /// [`RegionId`], when `site` is inside an outward-isolated region pinning outside itself,
    /// or when `target` is an inward-isolated region targeted from outside.
    pub fn validate_target_region_pin(
        &self,
        site: Location,
        target: Option<TargetSpace>,
    ) -> Result<(), String> {
        let Some(site_off) = site.offset() else {
            return Err("Cannot pin target region on an external location".to_string());
        };
        let Some(space) = target else {
            return Ok(());
        };
        let from_region = self.address_map.region_at_offset(site_off);
        if let Some(fr) = from_region {
            if matches!(fr.kind, RegionKind::NonAddressable) {
                return Err(format!(
                    "Cannot pin target region from non-addressable region {}",
                    fr.id
                ));
            }
            if fr.disallow_outward && space != TargetSpace::Region(fr.id) {
                return Err(format!(
                    "Region {} is outward-isolated and cannot pin targets outside itself",
                    fr.id
                ));
            }
        }
        if let TargetSpace::Region(rid) = space {
            let Some(reg) = self.address_map.region_by_id(rid) else {
                return Err(format!("Target region {rid} not found"));
            };
            if matches!(reg.kind, RegionKind::NonAddressable) {
                return Err(format!("Target region {rid} is non-addressable"));
            }
            if reg.disallow_inward && from_region.is_none_or(|fr| fr.id != rid) {
                return Err(format!(
                    "Target region {rid} is inward-isolated and cannot be targeted from outside"
                ));
            }
        }
        Ok(())
    }

    /// Creates a [`SetTargetRegion`](Command::SetTargetRegion) command for `site`.
    #[must_use]
    pub fn create_set_target_region_command(
        &self,
        site: Location,
        target: Option<TargetSpace>,
    ) -> Command {
        let old_target = self.annotations.get(site).and_then(|e| e.target_region);
        Command::SetTargetRegion {
            site,
            new_target: target,
            old_target,
        }
    }

    /// Returns the effective physical storage `PreLabel` name for `region_id`, preferring an
    /// explicit user [`AddressRegion::pre_label`] over an analyzer-generated
    /// `LabelKind::Auto` entry at [`Location::PreLabel`].
    #[must_use]
    pub fn effective_pre_label(&self, region_id: RegionId) -> Option<&str> {
        symbols::resolve_pre_label_name(&self.address_map, &self.labels, region_id)
    }

    /// Synchronizes any explicit user [`AddressRegion::pre_label`] values into
    /// `self.labels[Location::PreLabel(region.id)]`.
    pub(crate) fn sync_all_region_pre_labels_into_labels(&mut self) {
        for region in self.address_map.regions() {
            if let Some(name) = region.pre_label.as_deref().filter(|s| !s.is_empty()) {
                self.labels.insert(
                    Location::PreLabel(region.id),
                    vec![Label {
                        name: name.to_string(),
                        label_type: LabelType::UserDefined,
                        kind: LabelKind::User,
                    }],
                );
            }
        }
    }

    /// Returns the first [`AddressRegion`] whose physical storage `PreLabel` (user or
    /// auto-generated) sits at `addr` (without 16-bit wraparound past `$FFFF`), if any.
    #[must_use]
    pub fn find_active_pre_label_region(&self, addr: Addr) -> Option<&AddressRegion> {
        self.address_map.regions().iter().find(|r| {
            self.effective_pre_label(r.id).is_some()
                && self.address_map.checked_physical_addr(r.file_start) == Some(addr)
        })
    }

    /// Normalizes and validates an optional [`AddressRegion::pre_label`].
    ///
    /// Empty or whitespace-only inputs normalize to `Ok(None)`.
    ///
    /// # Errors
    ///
    /// Returns [`AddressMapError::InvalidPreLabel`] if the trimmed name is not
    /// a valid assembler identifier, collides with an existing label in
    /// [`Self::labels`], or collides with another region's `pre_label`.
    pub fn validate_region_pre_label(
        &self,
        pre_label: Option<&str>,
        exclude_region_id: Option<RegionId>,
    ) -> Result<Option<String>, AddressMapError> {
        let Some(raw) = pre_label else {
            return Ok(None);
        };
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        let mut chars = trimmed.chars();
        let valid = chars
            .next()
            .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
            && chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !valid {
            return Err(AddressMapError::InvalidPreLabel(format!(
                "Invalid pre-label name '{trimmed}' (must start with a letter or '_' and contain only ASCII letters, digits, or '_')"
            )));
        }
        if self.labels.iter().any(|(&loc, label_vec)| {
            exclude_region_id.is_none_or(|id| loc != Location::PreLabel(id))
                && label_vec.iter().any(|l| l.name == trimmed)
        }) {
            return Err(AddressMapError::InvalidPreLabel(format!(
                "Pre-label '{trimmed}' collides with an existing label"
            )));
        }
        if self.address_map.regions().iter().any(|r| {
            Some(r.id) != exclude_region_id && self.effective_pre_label(r.id) == Some(trimmed)
        }) {
            return Err(AddressMapError::InvalidPreLabel(format!(
                "Pre-label '{trimmed}' collides with another region pre-label"
            )));
        }
        Ok(Some(trimmed.to_string()))
    }

    /// Splits an inclusive `[s, e]` byte range at region boundaries `{r_start, r_end}`.
    #[must_use]
    fn partition_inclusive_range(
        s: usize,
        e: usize,
        r_start: usize,
        r_end: usize,
    ) -> Vec<(usize, usize)> {
        let mut cuts = Vec::with_capacity(2);
        if r_start > s && r_start <= e {
            cuts.push(r_start);
        }
        if r_end > s && r_end <= e && r_end != r_start {
            cuts.push(r_end);
        }
        let mut parts = Vec::with_capacity(cuts.len() + 1);
        let mut cur = s;
        for cut in cuts {
            if cur < cut {
                parts.push((cur, cut - 1));
                cur = cut;
            }
        }
        if cur <= e {
            parts.push((cur, e));
        }
        parts
    }

    /// Appends [`Command`]s that clip or split any straddling scopes and collapsed blocks at `[r_start, r_end)`,
    /// and removes or omits scope segments falling inside [`RegionKind::NonAddressable`].
    fn append_boundary_split_commands(
        &self,
        r_start: usize,
        r_end: usize,
        new_kind: RegionKind,
        cmds: &mut Vec<Command>,
    ) {
        let is_na = new_kind == RegionKind::NonAddressable;
        let in_new_region = |s: usize, e: usize| s >= r_start && e < r_end;
        let mut scheduled_inserts: BTreeMap<usize, usize> = BTreeMap::new();

        for (&s, &e) in self.annotations.scopes() {
            let parts = Self::partition_inclusive_range(s, e, r_start, r_end);
            if parts.len() <= 1 {
                if is_na && in_new_region(s, e) {
                    cmds.push(Command::RemoveScope {
                        start: s,
                        old_end: e,
                    });
                }
                continue;
            }

            if is_na && in_new_region(parts[0].0, parts[0].1) {
                cmds.push(Command::RemoveScope {
                    start: s,
                    old_end: e,
                });
            } else {
                cmds.push(Command::AddScope {
                    start: s,
                    end: parts[0].1,
                    old_end: Some(e),
                });
            }

            for &(sub_s, sub_e) in &parts[1..] {
                if is_na && in_new_region(sub_s, sub_e) {
                    continue;
                }
                if !self.annotations.scopes().contains_key(&sub_s) {
                    scheduled_inserts
                        .entry(sub_s)
                        .and_modify(|prev| *prev = (*prev).max(sub_e))
                        .or_insert(sub_e);
                }
            }
        }

        for (sub_s, sub_e) in scheduled_inserts {
            cmds.push(Command::AddScope {
                start: sub_s,
                end: sub_e,
                old_end: None,
            });
        }

        for &(s, e) in &self.collapsed_blocks {
            let parts = Self::partition_inclusive_range(s, e, r_start, r_end);
            if parts.len() > 1 {
                cmds.push(Command::UncollapseBlock { range: (s, e) });
                for &(sub_s, sub_e) in &parts {
                    cmds.push(Command::CollapseBlock {
                        range: (sub_s, sub_e),
                    });
                }
            }
        }
    }

    /// Builds an undoable command to add `region` to [`AppState::address_map`].
    ///
    /// Validates `AddressMap` invariants and `pre_label` global uniqueness, and automatically splits
    /// any straddling lexical `scopes` and `collapsed_blocks` inside a [`Command::Batch`].
    ///
    /// # Errors
    ///
    /// Returns [`CoreError::AddressMap`] when validation fails or `pre_label` collides.
    pub fn create_add_region_command(
        &self,
        mut region: AddressRegion,
    ) -> Result<Command, CoreError> {
        region.pre_label = self.validate_region_pre_label(region.pre_label.as_deref(), None)?;
        region.name = Self::normalize_region_name(region.name.take());

        let mut candidate = self.address_map.clone();
        candidate.insert_region_sorted(region.clone());
        candidate.validate(self.raw_data.len())?;

        let mut cmds = Vec::new();
        self.append_boundary_split_commands(
            region.file_start,
            region.file_end,
            region.kind,
            &mut cmds,
        );
        cmds.push(Command::AddAddressRegion(region));

        if cmds.len() == 1
            && let Some(single) = cmds.pop()
        {
            Ok(single)
        } else {
            Ok(Command::Batch(cmds))
        }
    }

    fn is_global_label_or_pre_label_taken(&self, name: &str) -> bool {
        self.labels
            .values()
            .any(|labels| labels.iter().any(|l| l.name == name))
            || self
                .address_map
                .regions()
                .iter()
                .any(|r| self.effective_pre_label(r.id) == Some(name))
    }

    fn default_scope_label_name(&self, start_off: usize, start_addr: Addr) -> String {
        let base = format!("scope_{:04X}", start_addr.0);
        if !self.is_global_label_or_pre_label_taken(&base) {
            return base;
        }
        if let Some(region) = self.address_map.region_at_offset(start_off) {
            let region_cand = format!("scope_{:04X}_r{}", start_addr.0, region.id.0);
            if !self.is_global_label_or_pre_label_taken(&region_cand) {
                return region_cand;
            }
        }
        let offset_cand = format!("scope_{:04X}_{start_off:x}", start_addr.0);
        if !self.is_global_label_or_pre_label_taken(&offset_cand) {
            return offset_cand;
        }
        for n in 2usize.. {
            let cand = format!("scope_{:04X}_{start_off:x}_{n}", start_addr.0);
            if !self.is_global_label_or_pre_label_taken(&cand) {
                return cand;
            }
        }
        base
    }

    fn normalize_region_name(name: Option<String>) -> Option<String> {
        let raw = name?;
        let single_line = raw.replace(['\r', '\n'], " ");
        let trimmed = single_line.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_string())
    }

    /// Builds an undoable command to update an existing [`AddressRegion`] in [`AppState::address_map`].
    ///
    /// Enforces `AddressMap` invariants and `pre_label` uniqueness, splits any newly straddling
    /// `scopes` / `collapsed_blocks`, and migrates external entries between
    /// [`ExternalSpace::Isolated`] and [`ExternalSpace::Base`] when `disallow_outward` toggles.
    ///
    /// # Errors
    ///
    /// Returns [`CoreError::AddressMap`] when the region is missing, validation fails, `pre_label`
    /// collides, or external space migration conflicts with an existing label or annotation.
    pub fn create_update_region_command(
        &self,
        mut region: AddressRegion,
    ) -> Result<Command, CoreError> {
        let old = self
            .address_map
            .region_by_id(region.id)
            .cloned()
            .ok_or(AddressMapError::RegionNotFound(region.id))?;

        region.pre_label =
            self.validate_region_pre_label(region.pre_label.as_deref(), Some(region.id))?;
        region.name = Self::normalize_region_name(region.name.take());
        if region.kind == RegionKind::NonAddressable {
            region.disallow_inward = false;
            region.disallow_outward = false;
        }

        let mut candidate = self.address_map.clone();
        candidate.replace_region(region.clone());
        candidate.validate(self.raw_data.len())?;

        let mut cmds = Vec::new();
        self.append_boundary_split_commands(
            region.file_start,
            region.file_end,
            region.kind,
            &mut cmds,
        );

        let prune_flags = RegionPruneFlags {
            pre_label: old.supports_pre_label() && !region.supports_pre_label(),
            target_pin: region.kind == RegionKind::NonAddressable
                || (!old.disallow_inward && region.disallow_inward),
            isolated: region.kind == RegionKind::NonAddressable && old.disallow_outward,
        };
        if prune_flags.pre_label || prune_flags.target_pin || prune_flags.isolated {
            self.append_prune_region_reference_commands(region.id, prune_flags, &mut cmds);
        }

        if region.kind != RegionKind::NonAddressable
            && old.disallow_outward != region.disallow_outward
        {
            self.append_disallow_outward_migration_commands(&old, &region, &candidate, &mut cmds)?;
        }

        // Apply `UpdateAddressRegion` after label/exclude migrations so `load_system_assets()`
        // runs against post-migration exclusions and does not overwrite migrated labels on Undo.
        cmds.push(Command::UpdateAddressRegion { old, new: region });

        if cmds.len() == 1
            && let Some(single) = cmds.pop()
        {
            Ok(single)
        } else {
            Ok(Command::Batch(cmds))
        }
    }

    /// Appends per-field [`Command`]s clearing `src_entry` at `src_loc` and optionally moving it
    /// to `dst` while remapping [`SymbolicOffset`] bases via `remap_sym`.
    fn append_entry_clear_or_move_commands(
        src_loc: Location,
        src_entry: &AddressEntry,
        dst: Option<(Location, Option<&AddressEntry>)>,
        remap_sym: &impl Fn(SymbolicOffset) -> SymbolicOffset,
        cmds: &mut Vec<Command>,
    ) {
        if src_entry.user_side_comment.is_some() {
            if let Some((dst_loc, dst_entry)) = dst {
                cmds.push(Command::SetUserSideComment {
                    location: dst_loc,
                    new_comment: src_entry.user_side_comment.clone(),
                    old_comment: dst_entry.and_then(|d| d.user_side_comment.clone()),
                });
            }
            cmds.push(Command::SetUserSideComment {
                location: src_loc,
                new_comment: None,
                old_comment: src_entry.user_side_comment.clone(),
            });
        }
        if src_entry.user_line_comment.is_some() {
            if let Some((dst_loc, dst_entry)) = dst {
                cmds.push(Command::SetUserLineComment {
                    location: dst_loc,
                    new_comment: src_entry.user_line_comment.clone(),
                    old_comment: dst_entry.and_then(|d| d.user_line_comment.clone()),
                });
            }
            cmds.push(Command::SetUserLineComment {
                location: src_loc,
                new_comment: None,
                old_comment: src_entry.user_line_comment.clone(),
            });
        }
        if src_entry.immediate_format.is_some() {
            if let Some((dst_loc, dst_entry)) = dst {
                cmds.push(Command::SetImmediateFormat {
                    location: dst_loc,
                    new_format: src_entry.immediate_format,
                    old_format: dst_entry.and_then(|d| d.immediate_format),
                });
            }
            cmds.push(Command::SetImmediateFormat {
                location: src_loc,
                new_format: None,
                old_format: src_entry.immediate_format,
            });
        }
        if src_entry.bookmark.is_some() {
            if let Some((dst_loc, dst_entry)) = dst {
                cmds.push(Command::SetBookmark {
                    location: dst_loc,
                    new_name: src_entry.bookmark.clone(),
                    old_name: dst_entry.and_then(|d| d.bookmark.clone()),
                });
            }
            cmds.push(Command::SetBookmark {
                location: src_loc,
                new_name: None,
                old_name: src_entry.bookmark.clone(),
            });
        }
        if src_entry.enum_usage.is_some() {
            if let Some((dst_loc, dst_entry)) = dst {
                cmds.push(Command::SetEnumUsage {
                    location: dst_loc,
                    new_enum: src_entry.enum_usage.clone(),
                    old_enum: dst_entry.and_then(|d| d.enum_usage.clone()),
                });
            }
            cmds.push(Command::SetEnumUsage {
                location: src_loc,
                new_enum: None,
                old_enum: src_entry.enum_usage.clone(),
            });
        }
        if src_entry.operand_offset.is_some() {
            if let Some((dst_loc, dst_entry)) = dst {
                cmds.push(Command::SetOperandOffset {
                    location: dst_loc,
                    new_offset: src_entry.operand_offset.map(remap_sym),
                    old_offset: dst_entry.and_then(|d| d.operand_offset),
                });
            }
            cmds.push(Command::SetOperandOffset {
                location: src_loc,
                new_offset: None,
                old_offset: src_entry.operand_offset,
            });
        }
        if src_entry.address_offset.is_some() {
            if let Some((dst_loc, dst_entry)) = dst {
                cmds.push(Command::SetAddressOffset {
                    location: dst_loc,
                    new_offset: src_entry.address_offset.map(remap_sym),
                    old_offset: dst_entry.and_then(|d| d.address_offset),
                });
            }
            cmds.push(Command::SetAddressOffset {
                location: src_loc,
                new_offset: None,
                old_offset: src_entry.address_offset,
            });
        }
        if src_entry.target_region.is_some() {
            if let Some((dst_loc, dst_entry)) = dst {
                cmds.push(Command::SetTargetRegion {
                    site: dst_loc,
                    new_target: src_entry.target_region,
                    old_target: dst_entry.and_then(|d| d.target_region),
                });
            }
            cmds.push(Command::SetTargetRegion {
                site: src_loc,
                new_target: None,
                old_target: src_entry.target_region,
            });
        }
    }

    /// Appends commands migrating external labels, annotations, excludes, and symbolic offset bases
    /// when `disallow_outward` toggles between `true` and `false`.
    fn append_disallow_outward_migration_commands(
        &self,
        old: &AddressRegion,
        new: &AddressRegion,
        candidate: &AddressMap,
        cmds: &mut Vec<Command>,
    ) -> Result<(), AddressMapError> {
        let pairs: Vec<(Location, Location)> = if old.disallow_outward && !new.disallow_outward {
            let mut addrs = BTreeSet::new();
            for loc in self.labels.keys() {
                if let Location::External {
                    addr,
                    space: ExternalSpace::Isolated(rid),
                } = *loc
                    && rid == old.id
                {
                    addrs.insert(addr);
                }
            }
            for (loc, _) in self.annotations.iter() {
                if let Location::External {
                    addr,
                    space: ExternalSpace::Isolated(rid),
                } = loc
                    && rid == old.id
                {
                    addrs.insert(addr);
                }
            }
            for &loc in &self.user_excluded_addresses {
                if let Location::External {
                    addr,
                    space: ExternalSpace::Isolated(rid),
                } = loc
                    && rid == old.id
                {
                    addrs.insert(addr);
                }
            }
            for (_, entry) in self.annotations.iter() {
                for sym in [entry.operand_offset, entry.address_offset]
                    .into_iter()
                    .flatten()
                {
                    if let SymbolicOffsetBase::Location(Location::External {
                        addr,
                        space: ExternalSpace::Isolated(rid),
                    }) = sym.base
                        && rid == old.id
                    {
                        addrs.insert(addr);
                    }
                }
            }
            addrs
                .into_iter()
                .map(|addr| {
                    let dst = candidate
                        .base_addr_to_offset(addr, self.raw_data.len())
                        .map_or_else(|| Location::external_base(addr), Location::Offset);
                    (Location::external_isolated(addr, old.id), dst)
                })
                .collect()
        } else if !old.disallow_outward && new.disallow_outward {
            // Move Base external entries only when referenced exclusively from inside `new`.
            let mut addrs = BTreeSet::new();
            for (&loc, refs) in &self.cross_refs {
                if let Location::External {
                    addr,
                    space: ExternalSpace::Base,
                } = loc
                    && !refs.is_empty()
                    && refs.iter().all(|xref| {
                        xref.from_offset
                            .is_some_and(|off| off >= new.file_start && off < new.file_end)
                    })
                {
                    addrs.insert(addr);
                }
            }
            addrs
                .into_iter()
                .map(|addr| {
                    (
                        Location::external_base(addr),
                        Location::external_isolated(addr, new.id),
                    )
                })
                .collect()
        } else {
            Vec::new()
        };

        let remap: BTreeMap<Location, Location> = pairs.iter().copied().collect();
        let remap_sym = |mut sym: SymbolicOffset| -> SymbolicOffset {
            if let SymbolicOffsetBase::Location(base_loc) = sym.base
                && let Some(&new_base) = remap.get(&base_loc)
            {
                sym.base = SymbolicOffsetBase::Location(new_base);
            }
            sym
        };

        let mut added_excludes = Vec::new();
        let mut removed_excludes = Vec::new();
        for &(src_loc, dst_loc) in &pairs {
            if self.user_excluded_addresses.contains(&src_loc) {
                removed_excludes.push(src_loc);
                if !self.user_excluded_addresses.contains(&dst_loc) {
                    added_excludes.push(dst_loc);
                }
            }
        }
        if !added_excludes.is_empty() || !removed_excludes.is_empty() {
            cmds.push(Command::UpdateUserExcludedAddresses {
                added: added_excludes,
                removed: removed_excludes,
            });
        }

        for &(src_loc, dst_loc) in &pairs {
            if let Some(src_labels) = self.labels.get(&src_loc) {
                let user_src: Vec<Label> = src_labels
                    .iter()
                    .filter(|l| l.kind == LabelKind::User)
                    .cloned()
                    .collect();
                if !user_src.is_empty() {
                    if let Some(dst_labels) = self.labels.get(&dst_loc)
                        && dst_labels.iter().any(|dl| {
                            dl.kind == LabelKind::User
                                && !user_src.iter().any(|sl| sl.name == dl.name)
                        })
                    {
                        return Err(AddressMapError::MigrationConflict(format!(
                            "Cannot migrate label from {src_loc} to {dst_loc}: destination already has a user label"
                        )));
                    }
                    let old_dst = self.labels.get(&dst_loc).cloned();
                    let mut merged_dst: Vec<Label> = old_dst
                        .as_ref()
                        .map(|existing| {
                            existing
                                .iter()
                                .filter(|dl| {
                                    dl.kind != LabelKind::User
                                        && !user_src.iter().any(|sl| sl.name == dl.name)
                                })
                                .cloned()
                                .collect()
                        })
                        .unwrap_or_default();
                    merged_dst.extend(user_src);
                    let remaining_src: Vec<Label> = src_labels
                        .iter()
                        .filter(|l| l.kind != LabelKind::User)
                        .cloned()
                        .collect();
                    let new_src = if remaining_src.is_empty() {
                        None
                    } else {
                        Some(remaining_src)
                    };
                    cmds.push(Command::SetLabel {
                        location: dst_loc,
                        new_label: Some(merged_dst),
                        old_label: old_dst,
                    });
                    cmds.push(Command::SetLabel {
                        location: src_loc,
                        new_label: new_src,
                        old_label: Some(src_labels.clone()),
                    });
                }
            }

            if let Some(src_entry) = self.annotations.get(src_loc) {
                let dst_entry = self.annotations.get(dst_loc);
                let remapped_operand = src_entry.operand_offset.map(remap_sym);
                let remapped_address = src_entry.address_offset.map(remap_sym);
                if let Some(dst) = dst_entry {
                    let conflicts = (src_entry.user_side_comment.is_some()
                        && dst.user_side_comment.is_some()
                        && src_entry.user_side_comment != dst.user_side_comment)
                        || (src_entry.user_line_comment.is_some()
                            && dst.user_line_comment.is_some()
                            && src_entry.user_line_comment != dst.user_line_comment)
                        || (src_entry.immediate_format.is_some()
                            && dst.immediate_format.is_some()
                            && src_entry.immediate_format != dst.immediate_format)
                        || (src_entry.bookmark.is_some()
                            && dst.bookmark.is_some()
                            && src_entry.bookmark != dst.bookmark)
                        || (src_entry.enum_usage.is_some()
                            && dst.enum_usage.is_some()
                            && src_entry.enum_usage != dst.enum_usage)
                        || (remapped_operand.is_some()
                            && dst.operand_offset.is_some()
                            && remapped_operand != dst.operand_offset)
                        || (remapped_address.is_some()
                            && dst.address_offset.is_some()
                            && remapped_address != dst.address_offset)
                        || (src_entry.target_region.is_some()
                            && dst.target_region.is_some()
                            && src_entry.target_region != dst.target_region);
                    if conflicts {
                        return Err(AddressMapError::MigrationConflict(format!(
                            "Cannot migrate annotations from {src_loc} to {dst_loc}: destination already has conflicting annotations"
                        )));
                    }
                }

                Self::append_entry_clear_or_move_commands(
                    src_loc,
                    src_entry,
                    Some((dst_loc, dst_entry)),
                    &remap_sym,
                    cmds,
                );
            }
        }

        // Migrate any SymbolicOffset bases on non-moved sites pointing at moved external locations.
        for (site_loc, entry) in self.annotations.iter() {
            if remap.contains_key(&site_loc) {
                continue;
            }
            if let Some(sym) = entry.operand_offset {
                let new_sym = remap_sym(sym);
                if new_sym != sym {
                    cmds.push(Command::SetOperandOffset {
                        location: site_loc,
                        new_offset: Some(new_sym),
                        old_offset: Some(sym),
                    });
                }
            }
            if let Some(sym) = entry.address_offset {
                let new_sym = remap_sym(sym);
                if new_sym != sym {
                    cmds.push(Command::SetAddressOffset {
                        location: site_loc,
                        new_offset: Some(new_sym),
                        old_offset: Some(sym),
                    });
                }
            }
        }

        Ok(())
    }

    /// Appends commands pruning dangling isolated labels/xrefs, pre-labels, target pins,
    /// annotations, and isolated excludes for `id` according to `flags`.
    fn append_prune_region_reference_commands(
        &self,
        id: RegionId,
        flags: RegionPruneFlags,
        cmds: &mut Vec<Command>,
    ) {
        let has_isolated_labels =
            flags.isolated && self.labels.keys().any(|loc| loc.is_isolated_in(id));
        let has_isolated_xrefs =
            flags.isolated && self.cross_refs.keys().any(|loc| loc.is_isolated_in(id));
        let pre_loc = Location::PreLabel(id);
        let has_pre_xrefs = flags.pre_label
            && (self.labels.contains_key(&pre_loc) || self.cross_refs.contains_key(&pre_loc));
        if has_isolated_labels || has_isolated_xrefs || has_pre_xrefs {
            let mut pruned_labels = self.labels.clone();
            if flags.isolated {
                pruned_labels.retain(|loc, _| !loc.is_isolated_in(id));
            }
            if flags.pre_label {
                pruned_labels.remove(&pre_loc);
            }
            let mut pruned_xrefs = self.cross_refs.clone();
            if flags.isolated {
                pruned_xrefs.retain(|loc, _| !loc.is_isolated_in(id));
            }
            if flags.pre_label {
                pruned_xrefs.remove(&pre_loc);
            }

            cmds.push(Command::SetAnalysisData {
                labels: pruned_labels,
                cross_refs: pruned_xrefs,
                old_labels: self.labels.clone(),
                old_cross_refs: self.cross_refs.clone(),
            });
        }

        let is_dangling_base = |sym: SymbolicOffset| -> bool {
            match sym.base {
                SymbolicOffsetBase::PreLabel(rid) => flags.pre_label && rid == id,
                SymbolicOffsetBase::Location(loc) => flags.isolated && loc.is_isolated_in(id),
            }
        };

        for (loc, entry) in self.annotations.iter() {
            if flags.isolated && loc.is_isolated_in(id) {
                Self::append_entry_clear_or_move_commands(loc, entry, None, &|s| s, cmds);
            } else {
                if entry.operand_offset.is_some_and(is_dangling_base) {
                    cmds.push(Command::SetOperandOffset {
                        location: loc,
                        new_offset: None,
                        old_offset: entry.operand_offset,
                    });
                }
                if entry.address_offset.is_some_and(is_dangling_base) {
                    cmds.push(Command::SetAddressOffset {
                        location: loc,
                        new_offset: None,
                        old_offset: entry.address_offset,
                    });
                }
                if flags.target_pin && entry.target_region == Some(TargetSpace::Region(id)) {
                    cmds.push(Command::SetTargetRegion {
                        site: loc,
                        new_target: None,
                        old_target: entry.target_region,
                    });
                }
            }
        }

        if flags.isolated {
            let isolated_excludes: Vec<Location> = self
                .user_excluded_addresses
                .iter()
                .copied()
                .filter(|loc| loc.is_isolated_in(id))
                .collect();
            if !isolated_excludes.is_empty() {
                cmds.push(Command::UpdateUserExcludedAddresses {
                    added: Vec::new(),
                    removed: isolated_excludes,
                });
            }
        }
    }

    /// Builds an undoable [`Command::Batch`] removing region `id` and pruning all dangling
    /// [`ExternalSpace::Isolated`] entries, [`SymbolicOffsetBase::PreLabel`] offsets, and
    /// [`TargetSpace::Region`] pins.
    ///
    /// # Errors
    ///
    /// Returns [`CoreError::AddressMap`] if `id` does not exist.
    pub fn create_remove_region_command(&self, id: RegionId) -> Result<Command, CoreError> {
        let old = self
            .address_map
            .region_by_id(id)
            .cloned()
            .ok_or(AddressMapError::RegionNotFound(id))?;

        let mut cmds = Vec::new();
        self.append_prune_region_reference_commands(
            id,
            RegionPruneFlags {
                pre_label: true,
                target_pin: true,
                isolated: true,
            },
            &mut cmds,
        );
        // Place `RemoveAddressRegion` right after `SetAnalysisData` so `load_system_assets()`
        // restores Base Space system labels onto uncovered offsets without `SetAnalysisData`
        // overwriting them.
        let remove_pos = cmds
            .iter()
            .position(|c| !matches!(c, Command::SetAnalysisData { .. }))
            .unwrap_or(cmds.len());
        cmds.insert(remove_pos, Command::RemoveAddressRegion(old));

        Ok(Command::Batch(cmds))
    }

    /// Creates a [`SetUserSideComment`](Command::SetUserSideComment) or
    /// [`SetUserLineComment`](Command::SetUserLineComment) command at `location`.
    #[must_use]
    pub fn create_set_comment_command_at(
        &self,
        location: Location,
        comment: Option<&str>,
        kind: CommentKind,
    ) -> Command {
        let new_comment = comment.filter(|s| !s.trim().is_empty()).map(String::from);

        match kind {
            CommentKind::Side => Command::SetUserSideComment {
                location,
                new_comment,
                old_comment: self
                    .annotations
                    .get(location)
                    .and_then(|e| e.user_side_comment.clone()),
            },
            CommentKind::Line => Command::SetUserLineComment {
                location,
                new_comment,
                old_comment: self
                    .annotations
                    .get(location)
                    .and_then(|e| e.user_line_comment.clone()),
            },
        }
    }

    /// Creates a [`SetUserSideComment`](Command::SetUserSideComment) or
    /// [`SetUserLineComment`](Command::SetUserLineComment) command at `address`.
    ///
    /// If `comment` is `None`, empty (`""`), or whitespace-only, `new_comment` is `None` so
    /// [`AnnotationManager`] removes the existing comment.
    #[must_use]
    pub fn create_set_comment_command(
        &self,
        address: Addr,
        comment: Option<&str>,
        kind: CommentKind,
    ) -> Command {
        let loc = self.addr_to_location_fallback(address);
        self.create_set_comment_command_at(loc, comment, kind)
    }

    /// Builds a [`Command`] to create, update, rename, or delete a project enum in `self.enums`,
    /// automatically updating or clearing matching `enum_usage` entries in `self.annotations`.
    #[must_use]
    pub fn create_apply_project_enum_command(
        &self,
        name: &str,
        definition: Option<EnumDefinition>,
        rename_from: Option<&str>,
    ) -> Command {
        let Some(def) = definition else {
            let old_definition = self.enums.get(name).cloned();
            let mut batch_cmds: Vec<Command> = self
                .annotations
                .iter()
                .filter(|(_, entry)| entry.enum_usage.as_deref() == Some(name))
                .map(|(location, _)| Command::SetEnumUsage {
                    location,
                    new_enum: None,
                    old_enum: Some(name.to_string()),
                })
                .collect();
            let delete_cmd = Command::SetEnumDefinition {
                name: name.to_string(),
                new_definition: None,
                old_definition,
            };
            if batch_cmds.is_empty() {
                return delete_cmd;
            }
            batch_cmds.push(delete_cmd);
            return Command::Batch(batch_cmds);
        };

        if let Some(old_name) = rename_from
            && old_name != name
        {
            let old_definition = self.enums.get(old_name).cloned();
            let existing_dest = self.enums.get(name).cloned();
            let mut batch_cmds: Vec<Command> = self
                .annotations
                .iter()
                .filter(|(_, entry)| entry.enum_usage.as_deref() == Some(old_name))
                .map(|(location, _)| Command::SetEnumUsage {
                    location,
                    new_enum: Some(name.to_string()),
                    old_enum: Some(old_name.to_string()),
                })
                .collect();
            batch_cmds.push(Command::SetEnumDefinition {
                name: old_name.to_string(),
                new_definition: None,
                old_definition,
            });
            batch_cmds.push(Command::SetEnumDefinition {
                name: name.to_string(),
                new_definition: Some(def),
                old_definition: existing_dest,
            });
            return Command::Batch(batch_cmds);
        }

        let old_definition = self.enums.get(name).cloned();
        Command::SetEnumDefinition {
            name: name.to_string(),
            new_definition: Some(def),
            old_definition,
        }
    }

    /// Checks whether `name` is valid for a new project enum.
    ///
    /// Ensures `name` is non-empty, uses only ASCII letters, digits, or `'_'`, and does not
    /// collide with local, global, or built-in enums.
    ///
    /// # Errors
    ///
    /// Returns an error message if `name` is empty, has invalid characters, or already exists.
    pub fn validate_new_enum_name(&self, name: &str) -> Result<(), String> {
        let name = name.trim();
        if name.is_empty() {
            return Err("Enum name cannot be empty".to_string());
        }
        if !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
            return Err("Enum name must be alphanumeric or underscores only".to_string());
        }
        if self.enums.contains_key(name)
            || self.user_global_enums.contains_key(name)
            || self.builtin_enums.contains_key(name)
        {
            return Err(format!("Enum '{name}' already exists"));
        }
        Ok(())
    }

    /// Resolves `value` against the enum annotation at `location`, if present.
    #[must_use]
    pub fn resolve_enum_value_at(&self, location: Location, value: u16) -> Option<String> {
        let enum_name = self.annotations.get(location)?.enum_usage.as_ref()?;
        self.enums
            .get(enum_name)
            .or_else(|| self.user_global_enums.get(enum_name))
            .or_else(|| self.builtin_enums.get(enum_name))
            .and_then(|enum_def| enum_def.variants.get(&value).cloned())
    }

    /// Resolves `value` against the enum annotation at `address`, if present.
    ///
    /// Searches project-local, user-global, and built-in enums in precedence order.
    #[must_use]
    pub fn resolve_enum_value(&self, address: Addr, value: u16) -> Option<String> {
        let loc = self.addr_to_location_fallback(address);
        self.resolve_enum_value_at(loc, value)
    }

    /// Gets an [`EnumDefinition`] by name from project-local, user-global, or built-in enums.
    #[must_use]
    pub fn enum_definition(&self, name: &str) -> Option<&EnumDefinition> {
        self.enums
            .get(name)
            .or_else(|| self.user_global_enums.get(name))
            .or_else(|| self.builtin_enums.get(name))
    }

    /// Returns `true` when byte `offset` starts a new sub-block inside a split byte table.
    ///
    /// Matches the sub-block split rules in `disassembler::handlers` and `analyzer::contiguous_block_len`.
    #[must_use]
    pub(crate) fn is_split_table_subblock_boundary_at_offset(&self, offset: usize) -> bool {
        if self.is_virtual_splitter_at_offset(offset) {
            return true;
        }
        self.annotations
            .get(Location::Offset(offset))
            .is_some_and(|e| e.user_line_comment.is_some() || e.user_side_comment.is_some())
    }

    /// Computes `(run_start_pc, byte_count)` for the contiguous `target_type` split-table
    /// sub-block containing byte offset `pc`, stopping at [`AddressRegion`] boundaries.
    #[must_use]
    pub(crate) fn split_table_subblock_bounds(
        &self,
        pc: usize,
        target_type: BlockType,
    ) -> (usize, usize) {
        let data_len = self.raw_data.len();
        let space_bounds = self.address_map.span_bounds_at(pc, data_len);
        let mut run_start = pc;
        while run_start > space_bounds.start {
            if self.is_split_table_subblock_boundary_at_offset(run_start) {
                break;
            }
            if self.block_types.get(run_start - 1) != Some(&target_type) {
                break;
            }
            run_start -= 1;
        }

        let mut count = 0;
        while run_start + count < space_bounds.end
            && self.block_types.get(run_start + count) == Some(&target_type)
        {
            if count > 0 && self.is_split_table_subblock_boundary_at_offset(run_start + count) {
                break;
            }
            count += 1;
        }

        (run_start, count)
    }

    /// Resolves exact byte offsets and runtime addresses for a 2-byte pair inside a
    /// [`BlockType::LoHiAddress`] or [`BlockType::HiLoAddress`] split address table.
    #[must_use]
    pub(crate) fn split_table_pair_in_bounds(
        &self,
        pc: usize,
        target_type: BlockType,
        run_start: usize,
        count: usize,
    ) -> Option<SplitTablePair> {
        if !matches!(target_type, BlockType::LoHiAddress | BlockType::HiLoAddress) {
            return None;
        }

        let pair_count = count / 2;
        let offset_in_run = pc.checked_sub(run_start)?;
        if pair_count == 0 || offset_in_run >= pair_count * 2 {
            return None;
        }

        let pair_idx = offset_in_run % pair_count;
        let first_off = run_start + pair_idx;
        let second_off = run_start + pair_count + pair_idx;
        let first_byte = *self.raw_data.get(first_off)?;
        let second_byte = *self.raw_data.get(second_off)?;
        let (lo, hi) = if target_type == BlockType::LoHiAddress {
            (first_byte, second_byte)
        } else {
            (second_byte, first_byte)
        };

        let first_addr = self.address_map.offset_to_addr(first_off)?;
        let second_addr = self.address_map.offset_to_addr(second_off)?;
        let raw_target = Addr(u16::from_le_bytes([lo, hi]));
        Some(SplitTablePair {
            first_off,
            second_off,
            first_addr,
            second_addr,
            raw_target,
        })
    }

    /// Resolves [`SplitTablePair`] when byte offset `pc` lies inside a valid
    /// 2-byte pair of a [`BlockType::LoHiAddress`] or [`BlockType::HiLoAddress`] split address table.
    #[must_use]
    pub(crate) fn split_table_pair_at_offset(&self, pc: usize) -> Option<SplitTablePair> {
        self.address_map.offset_to_addr(pc)?;
        let target_type = *self.block_types.get(pc)?;
        if !matches!(target_type, BlockType::LoHiAddress | BlockType::HiLoAddress) {
            return None;
        }

        let (run_start, count) = self.split_table_subblock_bounds(pc, target_type);
        self.split_table_pair_in_bounds(pc, target_type, run_start, count)
    }

    /// Resolves [`SplitTablePair`] when `addr` lies unambiguously inside a
    /// valid 2-byte pair of a [`BlockType::LoHiAddress`] or [`BlockType::HiLoAddress`] split address
    /// table.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn split_table_pair_at_address(&self, addr: Addr) -> Option<SplitTablePair> {
        let candidates = self
            .address_map
            .candidates_for_addr(addr, self.raw_data.len());
        match candidates.as_slice() {
            &[candidate] => self.split_table_pair_at_offset(candidate.offset),
            _ => None,
        }
    }

    /// Extracts [`OperandTargetSite`] records across inclusive byte offsets `start_pc..=end_pc`,
    /// enforcing hard [`AddressRegion`] boundaries and skipping `NonAddressable` spans.
    #[must_use]
    pub fn effective_targets_with_pair_in_offset_range(
        &self,
        start_pc: usize,
        end_pc: usize,
    ) -> Vec<OperandTargetSite> {
        let data_len = self.raw_data.len();
        if data_len == 0 || start_pc > end_pc || start_pc >= data_len {
            return Vec::new();
        }
        let end_pc = end_pc.min(data_len - 1);

        let mut seen = BTreeSet::new();
        let mut ordered = BTreeMap::new();
        let mut pc = start_pc;

        while pc <= end_pc {
            let space_bounds = self.address_map.span_bounds_at(pc, data_len);
            if self.address_map.offset_to_addr(pc).is_none() {
                pc = space_bounds.end;
                continue;
            }
            let space_end_inclusive = end_pc.min(space_bounds.end.saturating_sub(1));

            let current_type = self.block_types.get(pc).copied().unwrap_or(BlockType::Code);
            match current_type {
                BlockType::Code => {
                    let mut cur_pc = pc;
                    while cur_pc > space_bounds.start
                        && self.block_types.get(cur_pc - 1) == Some(&BlockType::Code)
                    {
                        cur_pc -= 1;
                    }

                    while cur_pc <= space_end_inclusive
                        && self.block_types.get(cur_pc) == Some(&BlockType::Code)
                    {
                        let opcode_byte = self.raw_data[cur_pc];
                        let valid_opcode = self
                            .disassembler
                            .opcodes
                            .get(usize::from(opcode_byte))
                            .and_then(|op| op.as_ref())
                            .filter(|op| !op.illegal || self.settings.use_illegal_opcodes);

                        let Some(opcode) = valid_opcode else {
                            cur_pc += 1;
                            continue;
                        };

                        if opcode.mnemonic == "BRK"
                            && !self.settings.brk_single_byte
                            && cur_pc + 1 < space_bounds.end
                            && self.block_types.get(cur_pc + 1) == Some(&BlockType::Code)
                        {
                            cur_pc += 2;
                            continue;
                        }

                        let size = usize::from(opcode.size);
                        let all_code = cur_pc + size <= space_bounds.end
                            && (1..size).all(|i| {
                                self.block_types.get(cur_pc + i) == Some(&BlockType::Code)
                            });
                        if !all_code {
                            cur_pc += 1;
                            continue;
                        }

                        if cur_pc >= start_pc
                            && let Some(site_addr) = self.address_map.offset_to_addr(cur_pc)
                        {
                            let site_location = Location::Offset(cur_pc);
                            let extracted = match opcode.mode {
                                AddressingMode::Immediate => self
                                    .annotations
                                    .get(site_location)
                                    .and_then(|e| e.immediate_format)
                                    .and_then(|fmt| match fmt {
                                        ImmediateFormat::LowByte(target)
                                        | ImmediateFormat::HighByte(target) => {
                                            Some((target, false))
                                        }
                                        _ => None,
                                    }),
                                AddressingMode::ZeroPage
                                | AddressingMode::ZeroPageX
                                | AddressingMode::ZeroPageY
                                | AddressingMode::IndirectX
                                | AddressingMode::IndirectY => {
                                    Some((Addr(u16::from(self.raw_data[cur_pc + 1])), true))
                                }
                                AddressingMode::Absolute
                                | AddressingMode::AbsoluteX
                                | AddressingMode::AbsoluteY
                                | AddressingMode::Indirect => Some((
                                    Addr(u16::from_le_bytes([
                                        self.raw_data[cur_pc + 1],
                                        self.raw_data[cur_pc + 2],
                                    ])),
                                    false,
                                )),
                                AddressingMode::Relative
                                | AddressingMode::Implied
                                | AddressingMode::Accumulator
                                | AddressingMode::Unknown => None,
                            };

                            if let Some((raw_target, is_zp)) = extracted
                                && seen.insert(site_location)
                            {
                                ordered.insert(
                                    cur_pc,
                                    OperandTargetSite {
                                        site_location,
                                        site_addr,
                                        raw_target,
                                        is_zero_page_mode: is_zp,
                                        second_pair_location: None,
                                        second_pair_addr: None,
                                    },
                                );
                            }
                        }

                        cur_pc += size;
                    }

                    pc = cur_pc.max(pc + 1);
                }
                BlockType::Address => {
                    let mut cur_pc = pc;
                    while cur_pc > space_bounds.start
                        && self.block_types.get(cur_pc - 1) == Some(&BlockType::Address)
                    {
                        cur_pc -= 1;
                    }

                    while cur_pc <= space_end_inclusive
                        && self.block_types.get(cur_pc) == Some(&BlockType::Address)
                    {
                        let has_pair = cur_pc + 1 < space_bounds.end
                            && self.block_types.get(cur_pc + 1) == Some(&BlockType::Address)
                            && !self.is_virtual_splitter_at_offset(cur_pc + 1);

                        if has_pair {
                            if cur_pc + 1 >= start_pc
                                && cur_pc <= end_pc
                                && let Some(word_addr) = self.address_map.offset_to_addr(cur_pc)
                            {
                                let raw_target = Addr(u16::from_le_bytes([
                                    self.raw_data[cur_pc],
                                    self.raw_data[cur_pc + 1],
                                ]));
                                let site_location = Location::Offset(cur_pc);
                                if seen.insert(site_location) {
                                    ordered.insert(
                                        cur_pc,
                                        OperandTargetSite {
                                            site_location,
                                            site_addr: word_addr,
                                            raw_target,
                                            is_zero_page_mode: false,
                                            second_pair_location: None,
                                            second_pair_addr: None,
                                        },
                                    );
                                }
                            }
                            cur_pc += 2;
                        } else {
                            cur_pc += 1;
                        }
                    }

                    pc = cur_pc.max(pc + 1);
                }
                BlockType::LoHiAddress | BlockType::HiLoAddress => {
                    let (run_start, count) = self.split_table_subblock_bounds(pc, current_type);
                    let pair_count = count / 2;
                    let sub_end_exclusive = (run_start + count).min(space_end_inclusive + 1);

                    if pair_count > 0 {
                        for b_pc in pc..sub_end_exclusive {
                            let offset_in_run = b_pc - run_start;
                            if offset_in_run >= pair_count * 2 {
                                break;
                            }
                            let pair_idx = offset_in_run % pair_count;
                            let first_byte = self.raw_data[run_start + pair_idx];
                            let second_byte = self.raw_data[run_start + pair_count + pair_idx];
                            let (lo, hi) = if current_type == BlockType::LoHiAddress {
                                (first_byte, second_byte)
                            } else {
                                (second_byte, first_byte)
                            };
                            let first_off = run_start + pair_idx;
                            let second_off = run_start + pair_count + pair_idx;
                            let site_location = Location::Offset(first_off);
                            if seen.insert(site_location)
                                && let (Some(site_addr), Some(second_addr)) = (
                                    self.address_map.offset_to_addr(first_off),
                                    self.address_map.offset_to_addr(second_off),
                                )
                            {
                                let raw_target = Addr(u16::from_le_bytes([lo, hi]));
                                ordered.insert(
                                    first_off,
                                    OperandTargetSite {
                                        site_location,
                                        site_addr,
                                        raw_target,
                                        is_zero_page_mode: false,
                                        second_pair_location: Some(Location::Offset(second_off)),
                                        second_pair_addr: Some(second_addr),
                                    },
                                );
                            }
                        }
                    }

                    pc = (run_start + count).max(pc + 1);
                }
                _ => {
                    pc += 1;
                }
            }
        }

        ordered.into_values().collect()
    }

    /// Extracts [`OperandTargetSite`] records across `start_addr..=end_addr`.
    ///
    /// Scans in `O(N)` time and deduplicates results by canonical `site_location` in ascending order.
    /// For [`BlockType::LoHiAddress`] and [`BlockType::HiLoAddress`] pairs, `site_addr` is the first-half
    /// byte address and `second_pair_addr` is `Some(second_half_addr)`. For [`BlockType::Code`] and
    /// [`BlockType::Address`] entries, `second_pair_addr` is `None`.
    #[must_use]
    pub fn effective_targets_with_pair_in_range(
        &self,
        start_addr: Addr,
        end_addr: Addr,
    ) -> Vec<OperandTargetSite> {
        if self.raw_data.is_empty() || start_addr > end_addr {
            return Vec::new();
        }

        let origin = self.origin();
        let data_len = self.raw_data.len();
        let bin_start = usize::from(origin.0);
        let bin_end = bin_start
            .saturating_add(data_len.saturating_sub(1))
            .min(0xFFFF);
        let clamped_start = usize::from(start_addr.0).max(bin_start);
        let clamped_end = usize::from(end_addr.0).min(bin_end);
        if clamped_start > clamped_end {
            return Vec::new();
        }

        let start_pc = clamped_start - bin_start;
        let end_pc = (clamped_end - bin_start).min(data_len.saturating_sub(1));
        self.effective_targets_with_pair_in_offset_range(start_pc, end_pc)
    }

    /// Extracts [`EffectiveTarget`] records across `start_addr..=end_addr`.
    ///
    /// # Examples
    ///
    /// ```
    /// use regenerator2000_core::state::{
    ///     Addr, AppState, BlockType, EffectiveTarget, OffsetAddressing,
    /// };
    ///
    /// let mut state = AppState::new();
    /// state.set_origin(Addr(0x1000));
    /// // $1000: STA $FC (ZeroPage), $1002: LDA $1FFF,X (AbsoluteX), $1005: BNE $1000 (Relative)
    /// state.raw_data = vec![0x85, 0xFC, 0xBD, 0xFF, 0x1F, 0xD0, 0xF9];
    /// state.block_types = vec![BlockType::Code; state.raw_data.len()];
    ///
    /// let targets = state.effective_targets_in_range(Addr(0x1000), Addr(0x1006));
    /// assert_eq!(
    ///     targets,
    ///     vec![
    ///         EffectiveTarget {
    ///             site_addr: Addr(0x1000),
    ///             raw_target: Addr(0x00FC),
    ///             addressing: OffsetAddressing::ZeroPage,
    ///         },
    ///         EffectiveTarget {
    ///             site_addr: Addr(0x1002),
    ///             raw_target: Addr(0x1FFF),
    ///             addressing: OffsetAddressing::Absolute,
    ///         },
    ///     ]
    /// );
    /// ```
    #[must_use]
    pub fn effective_targets_in_range(
        &self,
        start_addr: Addr,
        end_addr: Addr,
    ) -> Vec<EffectiveTarget> {
        self.effective_targets_with_pair_in_range(start_addr, end_addr)
            .into_iter()
            .map(|t| EffectiveTarget {
                site_addr: t.site_addr,
                raw_target: t.raw_target,
                addressing: OffsetAddressing::from_zero_page(t.is_zero_page_mode),
            })
            .collect()
    }

    /// Extracts the [`EffectiveTarget`] at the single address `addr`, if any.
    #[must_use]
    pub fn effective_target_at_address(&self, addr: Addr) -> Option<EffectiveTarget> {
        self.effective_targets_in_range(addr, addr)
            .into_iter()
            .next()
    }

    /// Returns active labels at `addr`, falling back to non-excluded [`AppState::system_labels`]
    /// when [`AppState::labels`] has no entry for `addr`.
    #[must_use]
    pub(crate) fn effective_labels_at(&self, addr: Addr) -> &[Label] {
        self.effective_labels_at_location(self.base_location_for_addr(addr))
    }

    /// Returns the inclusive [`OffsetSpan`] of the lexical scope enclosing `offset`.
    #[must_use]
    pub fn enclosing_scope_for_offset(&self, offset: usize) -> Option<OffsetSpan> {
        self.annotations
            .scopes()
            .range(..=offset)
            .next_back()
            .filter(|&(_, &e)| offset <= e)
            .map(|(&start, &end)| OffsetSpan { start, end })
    }

    /// Returns the inclusive [`AddrSpan`] of the lexical scope enclosing `addr` in `O(log S)` time.
    #[must_use]
    pub fn enclosing_scope_for_address(&self, addr: Addr) -> Option<AddrSpan> {
        let off = addr.offset_from(self.origin());
        if off >= self.raw_data.len() {
            return None;
        }
        self.enclosing_scope_for_offset(off).map(|span| AddrSpan {
            start: self.address_map.physical_addr(span.start),
            end: self.address_map.physical_addr(span.end),
        })
    }

    /// Resolves `base_str` to `(SymbolicOffsetBase, Addr)`, using `cache` to skip repeated scans.
    fn resolve_symbolic_base_cached(
        &self,
        base_str: &str,
        site_loc: Option<Location>,
        current_scope: Option<OffsetSpan>,
        cache: Option<&mut SymbolicBaseCache>,
    ) -> Result<(SymbolicOffsetBase, Addr), String> {
        let trimmed = base_str.trim();
        if let Some(c) = cache.as_deref()
            && let Some(entry) = &c.last
            && entry.token == trimmed
            && entry.site_loc == site_loc
            && entry.scope == current_scope
        {
            return entry.result.clone();
        }

        let res = self.resolve_symbolic_base(trimmed, site_loc, current_scope);
        if let Some(c) = cache {
            c.last = Some(CachedBaseLookup {
                token: trimmed.to_string(),
                site_loc,
                scope: current_scope,
                result: res.clone(),
            });
        }
        res
    }

    /// Searches `scopes` for `name`.
    fn find_label_in_scope(&self, name: &str, scopes: &[OffsetSpan]) -> Option<(Location, Addr)> {
        let stripped = name.strip_prefix(['_', '.', '@']);
        let matches_local = |l: &Label| {
            l.label_type == LabelType::LocalUserDefined
                && (l.name == name || stripped.is_some_and(|st| l.name == st))
        };
        for &span in scopes {
            for (&loc, label_vec) in self
                .labels
                .range(Location::Offset(span.start)..=Location::Offset(span.end))
            {
                let Some(addr) = self.location_to_addr(loc) else {
                    continue;
                };
                if label_vec.iter().any(|l| {
                    (l.name == name || matches_local(l))
                        && (l.kind == LabelKind::User
                            || !symbols::has_active_address_offset(
                                loc,
                                &self.labels,
                                &self.annotations,
                                &self.address_map,
                            ))
                }) {
                    return Some((loc, addr));
                }
            }
        }
        None
    }

    /// Returns the explicit [`AddressRegion`] containing or isolating `loc`, if any.
    #[must_use]
    fn region_for_location(&self, loc: Location) -> Option<&AddressRegion> {
        match loc {
            Location::Offset(off) => self.address_map.region_at_offset(off),
            Location::External {
                space: ExternalSpace::Isolated(rid),
                ..
            } => self.address_map.region_by_id(rid),
            Location::External {
                space: ExternalSpace::Base,
                ..
            } => None,
            Location::PreLabel(rid) => self.address_map.region_by_id(rid),
        }
    }

    /// Resolves a numeric `addr` to a [`SymbolicOffsetBase`] from optional `site_loc`, rejecting
    /// addresses claimed by multiple non-isolated spaces when not resolved by same-region priority.
    fn resolve_addr_to_symbolic_base_at(
        &self,
        site_loc: Option<Location>,
        addr: Addr,
    ) -> Result<SymbolicOffsetBase, String> {
        if let Some(site) = site_loc {
            match site {
                Location::Offset(site_off) => {
                    let pinned = self.annotations.get(site).and_then(|e| e.target_region);
                    return match self.address_map.resolve_target(
                        Some(site_off),
                        addr,
                        pinned,
                        self.raw_data.len(),
                    ) {
                        ResolutionTarget::Location(loc) => {
                            Ok(SymbolicOffsetBase::from_location(loc))
                        }
                        ResolutionTarget::Ambiguous(_) => Err(format!(
                            "Ambiguous base address '${:04X}' matches multiple regions",
                            addr.0
                        )),
                    };
                }
                Location::External {
                    space: ExternalSpace::Isolated(rid),
                    ..
                } => {
                    let loc = self
                        .address_map
                        .region_by_id(rid)
                        .and_then(|r| r.addr_to_offset(addr))
                        .map_or_else(|| Location::external_isolated(addr, rid), Location::Offset);
                    return Ok(SymbolicOffsetBase::Location(loc));
                }
                Location::External {
                    space: ExternalSpace::Base,
                    ..
                }
                | Location::PreLabel(_) => {}
            }
        }
        let candidates = self
            .address_map
            .candidates_for_addr(addr, self.raw_data.len());
        match candidates.as_slice() {
            [] => Ok(SymbolicOffsetBase::Location(Location::external_base(addr))),
            &[candidate] => Ok(SymbolicOffsetBase::Location(Location::Offset(
                candidate.offset,
            ))),
            _ => Err(format!(
                "Ambiguous base address '${:04X}' matches multiple regions",
                addr.0
            )),
        }
    }

    /// Resolves a base symbol identifier or numeric address literal to `(SymbolicOffsetBase, Addr)`.
    fn resolve_symbolic_base(
        &self,
        base_str: &str,
        site_loc: Option<Location>,
        current_scope: Option<OffsetSpan>,
    ) -> Result<(SymbolicOffsetBase, Addr), String> {
        let trimmed = base_str.trim();
        if trimmed.is_empty() {
            return Err("Missing base symbol or address".to_string());
        }

        // 1. Hexadecimal (`$XXXX`, `0xXXXX`) or decimal numeric address literals.
        if let Some(hex) = trimmed.strip_prefix('$') {
            let v = u16::from_str_radix(hex, 16)
                .map_err(|_| format!("Invalid hexadecimal base address '{trimmed}'"))?;
            let addr = Addr(v);
            let base = self.resolve_addr_to_symbolic_base_at(site_loc, addr)?;
            return Ok((base, addr));
        }
        if let Some(hex) = trimmed
            .strip_prefix("0x")
            .or_else(|| trimmed.strip_prefix("0X"))
        {
            let v = u16::from_str_radix(hex, 16)
                .map_err(|_| format!("Invalid hexadecimal base address '{trimmed}'"))?;
            let addr = Addr(v);
            let base = self.resolve_addr_to_symbolic_base_at(site_loc, addr)?;
            return Ok((base, addr));
        }
        if trimmed.bytes().next().is_some_and(|b| b.is_ascii_digit()) {
            let v: u16 = trimmed
                .parse()
                .map_err(|_| format!("Invalid decimal base address '{trimmed}'"))?;
            let addr = Addr(v);
            let base = self.resolve_addr_to_symbolic_base_at(site_loc, addr)?;
            return Ok((base, addr));
        }

        // 2. Explicit scope-qualified reference (`scope.member` or `scope::member`).
        let first_len = trimmed.chars().next().map_or(0, char::len_utf8);
        let scoped_split = trimmed.split_once("::").or_else(|| {
            trimmed[first_len..].find('.').map(|dot_rel| {
                (
                    &trimmed[..first_len + dot_rel],
                    &trimmed[first_len + dot_rel + 1..],
                )
            })
        });
        if let Some((scope_name, member_name)) = scoped_split {
            if scope_name.is_empty() || member_name.is_empty() {
                return Err(format!("Invalid scoped symbol '{trimmed}'"));
            }
            let matching_scopes: Vec<OffsetSpan> = self
                .annotations
                .scopes()
                .iter()
                .filter(|&(&s_off, _)| {
                    let s_loc = Location::Offset(s_off);
                    self.labels
                        .get(&s_loc)
                        .is_some_and(|v| v.iter().any(|l| l.name == scope_name))
                        && !symbols::has_active_address_offset(
                            s_loc,
                            &self.labels,
                            &self.annotations,
                            &self.address_map,
                        )
                })
                .map(|(&start, &end)| OffsetSpan { start, end })
                .collect();

            if matching_scopes.is_empty() {
                return Err(format!(
                    "Unknown scope '{scope_name}' in expression '{trimmed}'"
                ));
            }

            return self
                .find_label_in_scope(member_name, &matching_scopes)
                .map(|(loc, addr)| (SymbolicOffsetBase::Location(loc), addr))
                .ok_or_else(|| format!("Unknown scoped symbol '{trimmed}'"));
        }

        // 3. Unqualified or local-prefixed (`_name`, `.name`, `@name`) symbol inside `current_scope`.
        if let Some(span) = current_scope
            && let Some((loc, addr)) = self.find_label_in_scope(trimmed, &[span])
        {
            return Ok((SymbolicOffsetBase::Location(loc), addr));
        }

        // 4. Region `PreLabel` storage symbols.
        for region in self.address_map.regions() {
            if self.effective_pre_label(region.id) == Some(trimmed) {
                return Ok((
                    SymbolicOffsetBase::PreLabel(region.id),
                    self.address_map.physical_addr(region.file_start),
                ));
            }
        }

        // 5. Global symbol lookup ordered by precedence (`User` > `System` > `Auto`),
        // preferring labels within the same region as `site_loc` if auto labels collide.
        let site_region = site_loc
            .and_then(|loc| self.region_for_location(loc))
            .map(|r| r.id);
        let stripped_local = trimmed.strip_prefix(['_', '.', '@']);
        let mut best_match: Option<(u8, bool, Location, Addr)> = None;
        for (&loc, label_vec) in &self.labels {
            let Some(addr) = self.location_to_addr(loc) else {
                continue;
            };
            let same_region = site_region.is_some_and(|rid| match loc {
                Location::Offset(off) => self
                    .address_map
                    .region_at_offset(off)
                    .is_some_and(|r| r.id == rid),
                Location::External {
                    space: ExternalSpace::Isolated(r),
                    ..
                } => r == rid,
                Location::External {
                    space: ExternalSpace::Base,
                    ..
                }
                | Location::PreLabel(_) => false,
            });
            for label in label_vec {
                let matches_name = label.name == trimmed
                    || stripped_local.is_some_and(|st| {
                        label.label_type == LabelType::LocalUserDefined && label.name == st
                    });
                if !matches_name {
                    continue;
                }
                let rank = match label.kind {
                    LabelKind::User => 0,
                    LabelKind::System => 1,
                    LabelKind::Auto => 2,
                };
                let is_better = match best_match {
                    None => true,
                    Some((best_rank, best_same_region, _, _)) => {
                        rank < best_rank || (rank == best_rank && same_region && !best_same_region)
                    }
                };
                if !is_better {
                    continue;
                }
                if label.kind != LabelKind::User
                    && symbols::has_active_address_offset(
                        loc,
                        &self.labels,
                        &self.annotations,
                        &self.address_map,
                    )
                {
                    continue;
                }
                if label.label_type == LabelType::LocalUserDefined
                    && let Location::Offset(off) = loc
                    && self.enclosing_scope_for_offset(off).is_some()
                {
                    continue;
                }
                best_match = Some((rank, same_region, loc, addr));
                if rank == 0 && same_region {
                    return Ok((SymbolicOffsetBase::from_location(loc), addr));
                }
            }
        }

        let reduced_best = best_match.map(|(rank, _, loc, addr)| (rank, loc, addr));
        let final_best = self.resolve_unreferenced_system_base(trimmed, reduced_best);

        final_best
            .map(|(_, loc, addr)| (SymbolicOffsetBase::from_location(loc), addr))
            .ok_or_else(|| format!("Unknown base symbol '{trimmed}'"))
    }

    /// Checks `self.system_labels` for `trimmed` when no higher-rank match exists in `self.labels`.
    fn resolve_unreferenced_system_base(
        &self,
        trimmed: &str,
        mut best_match: Option<(u8, Location, Addr)>,
    ) -> Option<(u8, Location, Addr)> {
        if best_match.is_some_and(|(best_rank, _, _)| best_rank <= 1) {
            return best_match;
        }
        for (&addr, label_vec) in &self.system_labels {
            if !label_vec.iter().any(|l| l.name == trimmed) {
                continue;
            }
            let loc = self.base_location_for_addr(addr);
            if self.excluded_addresses.contains(&addr)
                || self.user_excluded_addresses.contains(&loc)
                || symbols::has_active_address_offset(
                    loc,
                    &self.labels,
                    &self.annotations,
                    &self.address_map,
                )
            {
                continue;
            }
            best_match = Some((1, loc, addr));
            break;
        }
        best_match
    }

    /// Returns `true` when `input` is a symbolic-offset clear token (`""`, `"0"`, `"+0"`, `"-0"`,
    /// `"$0"`, `"0x0"`, `"0X0"`) after trimming whitespace and balanced outer parentheses.
    #[must_use]
    pub fn is_symbolic_clear_input(input: &str) -> bool {
        let s = strip_balanced_parens(input);
        if matches!(s, "" | "0" | "+0" | "-0" | "$0" | "0x0" | "0X0") {
            return true;
        }
        if let Some(rest) = s.strip_prefix(['+', '-']) {
            let mag = rest.trim();
            return matches!(mag, "0" | "$0" | "0x0" | "0X0");
        }
        false
    }

    /// Parses a symbolic offset input expression against `effective_addr`.
    ///
    /// # Errors
    ///
    /// Returns a diagnostic message when the base symbol is unknown or the displacement overflows `i16`.
    /// Also returns an error when 16-bit arithmetic wraps, `base + offset != effective_addr`, or a
    /// zero-page instruction receives `base > $00FF`.
    ///
    /// # Examples
    ///
    /// ```
    /// use regenerator2000_core::state::{
    ///     Addr, AppState, Label, LabelKind, LabelType, Location, OffsetAddressing, OffsetRadix,
    ///     SymbolicOffset, SymbolicOffsetBase,
    /// };
    ///
    /// let mut state = AppState::new();
    /// let loc_400 = Location::external_base(Addr(0x0400));
    /// state.labels.insert(
    ///     loc_400,
    ///     vec![Label {
    ///         name: "SCREEN_RAM".to_string(),
    ///         kind: LabelKind::User,
    ///         label_type: LabelType::Field,
    ///     }],
    /// );
    ///
    /// // Bare base symbol auto-computes `offset = $0428 - $0400 = 40`:
    /// assert_eq!(
    ///     state.parse_symbolic_offset_input(
    ///         "SCREEN_RAM",
    ///         Addr(0x0428),
    ///         OffsetAddressing::Absolute,
    ///         None,
    ///     ),
    ///     Ok(Some(SymbolicOffset {
    ///         base: SymbolicOffsetBase::Location(loc_400),
    ///         offset: 40,
    ///         radix: OffsetRadix::Decimal,
    ///     }))
    /// );
    ///
    /// // Hexadecimal displacement preserves `OffsetRadix::Hex`:
    /// assert_eq!(
    ///     state.parse_symbolic_offset_input(
    ///         "SCREEN_RAM + $28",
    ///         Addr(0x0428),
    ///         OffsetAddressing::Absolute,
    ///         None,
    ///     ),
    ///     Ok(Some(SymbolicOffset {
    ///         base: SymbolicOffsetBase::Location(loc_400),
    ///         offset: 40,
    ///         radix: OffsetRadix::Hex,
    ///     }))
    /// );
    /// ```
    pub fn parse_symbolic_offset_input(
        &self,
        input: &str,
        effective_addr: Addr,
        addressing: OffsetAddressing,
        current_scope: Option<AddrSpan>,
    ) -> Result<Option<SymbolicOffset>, String> {
        let scope_offs = current_scope.map(|s| OffsetSpan {
            start: s.start.offset_from(self.origin()),
            end: s.end.offset_from(self.origin()),
        });
        self.parse_symbolic_offset_input_inner(
            input,
            None,
            effective_addr,
            addressing,
            scope_offs,
            None,
        )
    }

    /// Parses a symbolic offset input expression against `effective_addr` in the context of
    /// `site_loc` and byte-offset `current_scope`.
    ///
    /// # Errors
    ///
    /// Returns a diagnostic message when the base symbol is unknown, ambiguous across overlays,
    /// overflows `i16`, fails to evaluate to `effective_addr`, or supplies a non-zero-page base
    /// for a zero-page instruction.
    pub fn parse_symbolic_offset_input_at(
        &self,
        site_loc: Option<Location>,
        input: &str,
        effective_addr: Addr,
        addressing: OffsetAddressing,
        current_scope: Option<OffsetSpan>,
    ) -> Result<Option<SymbolicOffset>, String> {
        self.parse_symbolic_offset_input_inner(
            input,
            site_loc,
            effective_addr,
            addressing,
            current_scope,
            None,
        )
    }

    /// Test-only range-optimized variant of [`AppState::parse_symbolic_offset_input`] sharing `cache`
    /// across consecutive addresses (production callers use
    /// [`AppState::parse_symbolic_offset_input_at_cached`]).
    #[cfg(test)]
    pub(crate) fn parse_symbolic_offset_input_cached(
        &self,
        input: &str,
        effective_addr: Addr,
        addressing: OffsetAddressing,
        current_scope: Option<AddrSpan>,
        cache: &mut SymbolicBaseCache,
    ) -> Result<Option<SymbolicOffset>, String> {
        let scope_offs = current_scope.map(|s| OffsetSpan {
            start: s.start.offset_from(self.origin()),
            end: s.end.offset_from(self.origin()),
        });
        self.parse_symbolic_offset_input_inner(
            input,
            None,
            effective_addr,
            addressing,
            scope_offs,
            Some(cache),
        )
    }

    /// Range-optimized, location-aware variant of [`AppState::parse_symbolic_offset_input_at`].
    pub(crate) fn parse_symbolic_offset_input_at_cached(
        &self,
        site_loc: Option<Location>,
        input: &str,
        effective_addr: Addr,
        addressing: OffsetAddressing,
        current_scope: Option<OffsetSpan>,
        cache: &mut SymbolicBaseCache,
    ) -> Result<Option<SymbolicOffset>, String> {
        self.parse_symbolic_offset_input_inner(
            input,
            site_loc,
            effective_addr,
            addressing,
            current_scope,
            Some(cache),
        )
    }

    fn parse_symbolic_offset_input_inner(
        &self,
        input: &str,
        site_loc: Option<Location>,
        effective_addr: Addr,
        addressing: OffsetAddressing,
        current_scope: Option<OffsetSpan>,
        cache: Option<&mut SymbolicBaseCache>,
    ) -> Result<Option<SymbolicOffset>, String> {
        if Self::is_symbolic_clear_input(input) {
            return Ok(None);
        }
        let s = strip_balanced_parens(input);

        // 1. Leading `+` or `-`: signed displacement shorthand (`"+1"`, `"-1"`, `"- $10"`).
        if let Some(sign_char) = s.chars().next().filter(|&c| c == '+' || c == '-') {
            let mag_str = s[sign_char.len_utf8()..].trim();
            let (mag, radix) = parse_unsigned_offset_literal(mag_str)?;
            if mag == 0 {
                return Ok(None);
            }
            let signed_i64 = if sign_char == '-' {
                -i64::from(mag)
            } else {
                i64::from(mag)
            };
            let offset = i16::try_from(signed_i64).map_err(|_| {
                format!("Offset '{s}' overflows signed 16-bit displacement range (-32768..=32767)")
            })?;
            let base_i32 = i32::from(effective_addr.0) - i32::from(offset);
            if !(0..=0xFFFF).contains(&base_i32) {
                return Err(format!(
                    "Offset '{s}' for ${effective_addr:04X} produces out-of-bounds base address (must lie within $0000..=$FFFF)"
                ));
            }
            let base_addr = Addr(base_i32 as u16);
            if addressing.is_zero_page() && base_addr.0 > 0x00FF {
                return Err(format!(
                    "2-byte zero-page instruction targeting ${:02X} requires a zero-page base address (<= $00FF), got ${base_addr:04X}",
                    effective_addr.0
                ));
            }
            let base = self.resolve_addr_to_symbolic_base_at(site_loc, base_addr)?;
            return Ok(Some(SymbolicOffset {
                base,
                offset,
                radix,
            }));
        }

        // 2. Binary `base +/- offset` expression.
        if let Some(op_idx) = s.find(['+', '-']) {
            let base_str = s[..op_idx].trim();
            let op_char = s.as_bytes()[op_idx] as char;
            let rhs_str = s[op_idx + 1..].trim();
            if base_str.is_empty() || rhs_str.is_empty() {
                return Err(format!("Malformed symbolic offset expression '{s}'"));
            }

            let (base, base_addr) =
                self.resolve_symbolic_base_cached(base_str, site_loc, current_scope, cache)?;
            let (mag, radix) = parse_unsigned_offset_literal(rhs_str)?;
            let signed_i64 = if op_char == '-' {
                -i64::from(mag)
            } else {
                i64::from(mag)
            };

            let eval_i64 = i64::from(base_addr.0) + signed_i64;
            if !(0..=0xFFFF).contains(&eval_i64) {
                return Err(format!(
                    "Expression '{s}' evaluates outside non-wrapping 16-bit address bounds ($0000..=$FFFF)"
                ));
            }

            let eval_addr = Addr(eval_i64 as u16);
            if eval_addr != effective_addr {
                if let Some(suggested) = SymbolicOffset::from_base_and_effective(
                    base,
                    effective_addr,
                    radix,
                    &self.address_map,
                ) {
                    let suggestion = suggested.format_expression(base_str, OffsetParentheses::Bare);
                    return Err(format!(
                        "Expression '{s}' evaluates to ${eval_addr:04X}, expected ${effective_addr:04X} (try '{suggestion}')"
                    ));
                }
                if base_addr == effective_addr {
                    return Err(format!(
                        "Expression '{s}' evaluates to ${eval_addr:04X}, expected ${effective_addr:04X}. Offset is 0. Use '' to clear."
                    ));
                }
                return Err(format!(
                    "Expression '{s}' evaluates to ${eval_addr:04X}, expected ${effective_addr:04X}"
                ));
            }

            if signed_i64 == 0 {
                return Ok(None);
            }

            let offset = i16::try_from(signed_i64).map_err(|_| {
                format!(
                    "Offset in '{s}' overflows signed 16-bit displacement range (-32768..=32767)"
                )
            })?;

            if addressing.is_zero_page() && base_addr.0 > 0x00FF {
                return Err(format!(
                    "2-byte zero-page instruction targeting ${:02X} requires a zero-page base symbol (<= $00FF), got '{base_str}' (${base_addr:04X})",
                    effective_addr.0
                ));
            }

            return Ok(Some(SymbolicOffset {
                base,
                offset,
                radix,
            }));
        }

        // 3. Bare base symbol or base address (`"SCREEN_RAM"`, `"$0400"`).
        let (base, base_addr) =
            self.resolve_symbolic_base_cached(s, site_loc, current_scope, cache)?;
        if base_addr == effective_addr {
            return Ok(None);
        }
        let diff = i32::from(effective_addr.0) - i32::from(base_addr.0);
        let offset = i16::try_from(diff).map_err(|_| {
            format!(
                "Displacement {diff} from '{s}' (${base_addr:04X}) to ${effective_addr:04X} overflows signed 16-bit range (-32768..=32767)"
            )
        })?;
        if addressing.is_zero_page() && base_addr.0 > 0x00FF {
            return Err(format!(
                "2-byte zero-page instruction targeting ${:02X} requires a zero-page base symbol (<= $00FF), got '{s}' (${base_addr:04X})",
                effective_addr.0
            ));
        }

        Ok(Some(SymbolicOffset {
            base,
            offset,
            radix: OffsetRadix::Decimal,
        }))
    }

    /// Formats `sym` into an unparenthesized assembler expression string (such as `"zp_ptr + 1"`
    /// or `"l00 + 1"`) using the active [`Formatter`].
    #[must_use]
    pub fn format_symbolic_offset(
        &self,
        sym: SymbolicOffset,
        site_addr: Option<Addr>,
        addressing: OffsetAddressing,
    ) -> String {
        let site_loc = site_addr.and_then(|sa| {
            let cands = self
                .address_map
                .candidates_for_addr(sa, self.raw_data.len());
            match cands.as_slice() {
                &[candidate] => Some(Location::Offset(candidate.offset)),
                _ => None,
            }
        });
        self.format_symbolic_offset_at(sym, site_loc, addressing)
    }

    /// Formats `sym` into an unparenthesized assembler expression string for `site_loc`.
    #[must_use]
    pub fn format_symbolic_offset_at(
        &self,
        sym: SymbolicOffset,
        site_loc: Option<Location>,
        addressing: OffsetAddressing,
    ) -> String {
        let formatter = Disassembler::formatter(self.settings.assembler);
        if let SymbolicOffsetBase::PreLabel(rid) = sym.base {
            let name = self
                .address_map
                .region_by_id(rid)
                .and_then(|r| {
                    self.effective_pre_label(r.id)
                        .map(str::to_string)
                        .or_else(|| {
                            let addr = self.address_map.physical_addr(r.file_start);
                            Some(if addressing.is_zero_page() && addr.0 <= 0x00FF {
                                formatter.format_byte(addr.0 as u8)
                            } else {
                                formatter.format_address(addr)
                            })
                        })
                })
                .unwrap_or_else(|| formatter.format_address(Addr::ZERO));
            return sym.format_expression(&name, OffsetParentheses::Bare);
        }

        let base_loc = sym.base.to_location();
        let supports_scopes = formatter.supports_scopes();

        let scope_header_name = |s_off: usize| -> Option<String> {
            let s_loc = Location::Offset(s_off);
            let s_addr = self.address_map.offset_to_addr(s_off)?;
            (!symbols::has_active_address_offset(
                s_loc,
                &self.labels,
                &self.annotations,
                &self.address_map,
            ))
            .then(|| {
                self.labels.get(&s_loc).and_then(|v| {
                    disassembler::resolve_label(v, s_addr.0, &self.settings).map(|l| l.name.clone())
                })
            })
            .flatten()
        };

        let base_scope = supports_scopes
            .then(|| {
                base_loc
                    .offset()
                    .and_then(|off| self.enclosing_scope_for_offset(off))
            })
            .flatten();
        let base_scope_name = base_scope.and_then(|span| scope_header_name(span.start));
        let current_scope_name = supports_scopes
            .then(|| {
                site_loc
                    .and_then(Location::offset)
                    .and_then(|off| self.enclosing_scope_for_offset(off))
                    .and_then(|span| scope_header_name(span.start))
            })
            .flatten();

        let local_map = base_scope.and_then(|span| {
            if span.start >= self.raw_data.len() {
                return None;
            }
            let clamped_end = span.end.min(self.raw_data.len().saturating_sub(1));
            Some(symbols::compute_local_label_names_in_range(
                &self.disassembler.opcodes,
                &self.raw_data,
                &self.address_map,
                &self.labels,
                &self.annotations,
                span.start,
                clamped_end,
                formatter,
            ))
        });

        let mut scope_map = ScopeNameMap::default();
        if let (Some(span), Some(sname)) = (base_scope, base_scope_name) {
            scope_map.insert_range(span.start, span.end, sname);
        }

        let sys_fallback = self
            .labels
            .get(&base_loc)
            .is_none_or(Vec::is_empty)
            .then(|| {
                let is_base_space = match base_loc {
                    Location::Offset(off) => self.address_map.region_at_offset(off).is_none(),
                    Location::External { space, .. } => space == ExternalSpace::Base,
                    Location::PreLabel(_) => false,
                };
                is_base_space
                    .then(|| {
                        let eff = self.effective_labels_at_location(base_loc);
                        (!eff.is_empty()).then(|| BTreeMap::from([(base_loc, eff.to_vec())]))
                    })
                    .flatten()
            })
            .flatten();
        let labels_for_base = sys_fallback.as_ref().unwrap_or(&self.labels);

        symbols::format_symbolic_offset_expr(
            sym,
            &self.address_map,
            labels_for_base,
            &self.settings,
            &self.annotations,
            local_map.as_ref(),
            (!scope_map.is_empty()).then_some(&scope_map),
            current_scope_name.as_deref(),
            formatter.scope_resolution_separator(),
            formatter.local_label_prefix(),
            OffsetParentheses::Bare,
            |b_addr| {
                if addressing.is_zero_page() && b_addr.0 <= 0x00FF {
                    formatter.format_byte(b_addr.0 as u8)
                } else {
                    formatter.format_address(b_addr)
                }
            },
        )
    }

    /// Resolves `addr` to a [`Location`] relative to optional `site_loc`, honoring
    /// same-region priority and pinned `target_region`.
    #[must_use]
    pub(crate) fn resolve_location_from_site(
        &self,
        site_loc: Option<Location>,
        addr: Addr,
    ) -> Option<Location> {
        if let Some(site) = site_loc {
            if let Location::External {
                space: ExternalSpace::Isolated(rid),
                ..
            } = site
            {
                return Some(
                    self.address_map
                        .region_by_id(rid)
                        .and_then(|r| r.addr_to_offset(addr))
                        .map_or_else(|| Location::external_isolated(addr, rid), Location::Offset),
                );
            }
            let pinned_space = self.annotations.get(site).and_then(|e| e.target_region);
            return match self.address_map.resolve_target(
                site.offset(),
                addr,
                pinned_space,
                self.raw_data.len(),
            ) {
                ResolutionTarget::Location(loc) => Some(loc),
                ResolutionTarget::Ambiguous(_) => None,
            };
        }
        let candidates = self
            .address_map
            .candidates_for_addr(addr, self.raw_data.len());
        match candidates.as_slice() {
            [] => Some(Location::external_base(addr)),
            &[candidate] => Some(Location::Offset(candidate.offset)),
            _ => None,
        }
    }

    /// Returns effective labels bound directly to `loc`, falling back to `system_labels` only
    /// when `loc` belongs to Base Space.
    #[must_use]
    pub(super) fn effective_labels_at_location(&self, loc: Location) -> &[Label] {
        if let Some(v) = self.labels.get(&loc).filter(|v| !v.is_empty()) {
            return v.as_slice();
        }
        let base_addr = match loc {
            Location::Offset(off) => {
                if self.address_map.region_at_offset(off).is_some() {
                    return &[];
                }
                self.address_map.offset_to_addr(off)
            }
            Location::External {
                addr,
                space: ExternalSpace::Base,
            } => Some(addr),
            Location::External {
                space: ExternalSpace::Isolated(_),
                ..
            }
            | Location::PreLabel(_) => None,
        };
        if let Some(addr) = base_addr
            && !self.excluded_addresses.contains(&addr)
            && !self.user_excluded_addresses.contains(&loc)
            && let Some(sys_v) = self.system_labels.get(&addr).filter(|v| !v.is_empty())
        {
            return sys_v.as_slice();
        }
        &[]
    }

    /// Suggests a [`SymbolicOffsetSuggestion`] for `effective_addr` (optionally referenced from
    /// `site_addr`).
    #[must_use]
    pub fn suggest_symbolic_offset(
        &self,
        site_addr: Option<Addr>,
        effective_addr: Addr,
        addressing: OffsetAddressing,
    ) -> SymbolicOffsetSuggestion {
        let site_loc = site_addr.and_then(|site| {
            let candidates = self
                .address_map
                .candidates_for_addr(site, self.raw_data.len());
            match candidates.as_slice() {
                &[candidate] => Some(Location::Offset(candidate.offset)),
                _ => None,
            }
        });
        self.suggest_symbolic_offset_at(site_loc, effective_addr, addressing)
    }

    /// Suggests a [`SymbolicOffsetSuggestion`] for `effective_addr` at explicit `site_loc`.
    #[must_use]
    pub fn suggest_symbolic_offset_at(
        &self,
        site_loc: Option<Location>,
        effective_addr: Addr,
        addressing: OffsetAddressing,
    ) -> SymbolicOffsetSuggestion {
        if let Some(site_loc) = site_loc {
            let tier1 = self
                .annotations
                .get(site_loc)
                .and_then(|e| e.operand_offset)
                .filter(|sym| {
                    sym.matches_target(effective_addr, &self.address_map)
                        && (!addressing.is_zero_page()
                            || sym
                                .base_addr(&self.address_map)
                                .is_some_and(|a| a.0 <= 0x00FF))
                })
                .or_else(|| {
                    site_loc
                        .offset()
                        .and_then(|pc| self.split_table_pair_at_offset(pc))
                        .and_then(|pair| {
                            let first_loc = Location::Offset(pair.first_off);
                            let second_loc = Location::Offset(pair.second_off);
                            self.annotations
                                .get(first_loc)
                                .and_then(|e| e.operand_offset)
                                .or_else(|| {
                                    self.annotations
                                        .get(second_loc)
                                        .and_then(|e| e.operand_offset)
                                })
                                .filter(|sym| {
                                    sym.matches_target(effective_addr, &self.address_map)
                                        && (!addressing.is_zero_page()
                                            || sym
                                                .base_addr(&self.address_map)
                                                .is_some_and(|a| a.0 <= 0x00FF))
                                })
                        })
                });
            if let Some(sym) = tier1 {
                return SymbolicOffsetSuggestion {
                    expression: self.format_symbolic_offset_at(sym, Some(site_loc), addressing),
                    default_is_global: false,
                };
            }
        }

        let eff_loc_opt = self.resolve_location_from_site(site_loc, effective_addr);

        if let Some(eff_loc) = eff_loc_opt
            && symbols::has_active_address_offset(
                eff_loc,
                &self.labels,
                &self.annotations,
                &self.address_map,
            )
            && let Some(sym) = self
                .annotations
                .get(eff_loc)
                .and_then(|e| e.address_offset)
                .filter(|sym| {
                    sym.matches_target(effective_addr, &self.address_map)
                        && (!addressing.is_zero_page()
                            || sym
                                .base_addr(&self.address_map)
                                .is_some_and(|a| a.0 <= 0x00FF))
                })
        {
            return SymbolicOffsetSuggestion {
                expression: self.format_symbolic_offset_at(sym, site_loc, addressing),
                default_is_global: true,
            };
        }

        let is_code_memory_site = site_loc.and_then(|l| l.offset()).is_some_and(|pc| {
            if self.block_types.get(pc) != Some(&BlockType::Code) {
                return false;
            }
            self.raw_data
                .get(pc)
                .and_then(|&b| self.disassembler.opcodes.get(usize::from(b)))
                .and_then(|op| op.as_ref())
                .is_some_and(|op| op.mode != AddressingMode::Immediate)
        });

        let site_region = site_loc.and_then(|loc| self.region_for_location(loc));
        let is_outward_isolated = site_region.is_some_and(|r| r.disallow_outward);

        let resolve_cand_loc =
            |addr: Addr| -> Option<Location> { self.resolve_location_from_site(site_loc, addr) };
        let has_unsuppressed_label = |addr: Addr| -> bool {
            let Some(loc) = resolve_cand_loc(addr) else {
                return false;
            };
            !self.effective_labels_at_location(loc).is_empty()
                && !symbols::has_active_address_offset(
                    loc,
                    &self.labels,
                    &self.annotations,
                    &self.address_map,
                )
        };
        let has_user_or_system_label_at_loc = |loc: Location| -> bool {
            !symbols::has_active_address_offset(
                loc,
                &self.labels,
                &self.annotations,
                &self.address_map,
            ) && self
                .effective_labels_at_location(loc)
                .iter()
                .any(|l| matches!(l.kind, LabelKind::User | LabelKind::System))
        };
        let has_user_or_system_label = |addr: Addr| -> bool {
            resolve_cand_loc(addr).is_some_and(has_user_or_system_label_at_loc)
        };

        let plus1_pre_label = (!is_outward_isolated && effective_addr.0 < 0xFFFF)
            .then(|| Addr(effective_addr.0 + 1))
            .filter(|&cand| !addressing.is_zero_page() || cand.0 <= 0x00FF)
            .and_then(|cand| {
                self.address_map
                    .regions()
                    .iter()
                    .find(|r| {
                        self.effective_pre_label(r.id).is_some()
                            && self.address_map.checked_physical_addr(r.file_start) == Some(cand)
                    })
                    .map(|r| SymbolicOffset {
                        base: SymbolicOffsetBase::PreLabel(r.id),
                        offset: -1,
                        radix: OffsetRadix::Decimal,
                    })
            });

        let plus1_candidate = plus1_pre_label.or_else(|| {
            (effective_addr.0 < 0xFFFF)
                .then(|| Addr(effective_addr.0 + 1))
                .filter(|&cand| {
                    (!addressing.is_zero_page() || cand.0 <= 0x00FF) && has_unsuppressed_label(cand)
                })
                .and_then(|cand| {
                    resolve_cand_loc(cand).map(|loc| SymbolicOffset {
                        base: SymbolicOffsetBase::Location(loc),
                        offset: -1,
                        radix: OffsetRadix::Decimal,
                    })
                })
        });

        let loc_in_isolated_region = |loc: Location, rid: RegionId| -> bool {
            match loc {
                Location::Offset(off) => self
                    .address_map
                    .region_at_offset(off)
                    .is_some_and(|r| r.id == rid),
                Location::External {
                    space: ExternalSpace::Isolated(r),
                    ..
                } => r == rid,
                Location::External {
                    space: ExternalSpace::Base,
                    ..
                }
                | Location::PreLabel(_) => false,
            }
        };

        let site_region_id = site_region.map(|r| r.id);
        let prev_from_labels = self
            .labels
            .iter()
            .filter(|&(&loc, _)| {
                if let Some(region) = site_region
                    && is_outward_isolated
                {
                    return loc_in_isolated_region(loc, region.id);
                }
                match loc {
                    Location::External {
                        space: ExternalSpace::Isolated(_),
                        ..
                    }
                    | Location::PreLabel(_) => false,
                    Location::Offset(off) => self
                        .address_map
                        .region_at_offset(off)
                        .is_none_or(|r| !r.disallow_inward || site_region_id == Some(r.id)),
                    Location::External {
                        space: ExternalSpace::Base,
                        ..
                    } => true,
                }
            })
            .filter_map(|(&loc, _)| {
                let cand = self.location_to_addr(loc)?;
                if cand < effective_addr
                    && effective_addr.0 - cand.0 <= 0x0400
                    && (!addressing.is_zero_page() || cand.0 <= 0x00FF)
                    && has_user_or_system_label_at_loc(loc)
                {
                    let same_region = site_region_id.is_some_and(|rid| {
                        self.region_for_location(loc).is_some_and(|r| r.id == rid)
                    });
                    Some((cand, same_region, loc))
                } else {
                    None
                }
            })
            .max_by_key(|&(cand, same_region, _)| (cand, same_region))
            .map(|(cand, _, loc)| (cand, loc));
        let prev_from_system = (!is_outward_isolated)
            .then(|| {
                self.system_labels
                    .range(..effective_addr)
                    .rev()
                    .map(|(&cand, _)| cand)
                    .take_while(|&cand| effective_addr.0 - cand.0 <= 0x0400)
                    .find_map(|cand| {
                        let loc = resolve_cand_loc(cand)?;
                        let is_base_loc = match loc {
                            Location::Offset(off) => {
                                self.address_map.region_at_offset(off).is_none()
                            }
                            Location::External {
                                space: ExternalSpace::Base,
                                ..
                            } => true,
                            Location::External {
                                space: ExternalSpace::Isolated(_),
                                ..
                            }
                            | Location::PreLabel(_) => false,
                        };
                        (is_base_loc
                            && (!addressing.is_zero_page() || cand.0 <= 0x00FF)
                            && has_user_or_system_label_at_loc(loc))
                        .then_some((cand, loc))
                    })
            })
            .flatten();
        let prev_label_cand = prev_from_labels
            .into_iter()
            .chain(prev_from_system)
            .max_by_key(|&(cand, _)| cand)
            .map(|(cand, loc)| (cand, SymbolicOffsetBase::Location(loc)));
        let prev_pre_label_cand = (!is_outward_isolated)
            .then(|| {
                self.address_map
                    .regions()
                    .iter()
                    .filter(|r| self.effective_pre_label(r.id).is_some())
                    .filter_map(|r| {
                        self.address_map
                            .checked_physical_addr(r.file_start)
                            .map(|phys| (phys, r.id))
                    })
                    .filter(|&(cand, _)| {
                        cand < effective_addr
                            && effective_addr.0 - cand.0 <= 0x0400
                            && (!addressing.is_zero_page() || cand.0 <= 0x00FF)
                    })
                    .max_by_key(|&(cand, _)| cand)
                    .map(|(cand, rid)| (cand, SymbolicOffsetBase::PreLabel(rid)))
            })
            .flatten();
        let prev_user_sys_candidate = [prev_label_cand, prev_pre_label_cand]
            .into_iter()
            .flatten()
            .max_by_key(|&(cand, _)| cand)
            .and_then(|(_, base)| {
                SymbolicOffset::from_base_and_effective(
                    base,
                    effective_addr,
                    OffsetRadix::Decimal,
                    &self.address_map,
                )
            });

        let prev_adj_auto_candidate = (effective_addr.0 > 0)
            .then(|| Addr(effective_addr.0 - 1))
            .filter(|&cand| {
                (!addressing.is_zero_page() || cand.0 <= 0x00FF) && has_unsuppressed_label(cand)
            })
            .and_then(|cand| {
                resolve_cand_loc(cand).map(|loc| SymbolicOffset {
                    base: SymbolicOffsetBase::Location(loc),
                    offset: 1,
                    radix: OffsetRadix::Decimal,
                })
            });

        let chosen = if site_loc.is_some() && !is_code_memory_site {
            plus1_candidate
                .or(prev_user_sys_candidate)
                .or(prev_adj_auto_candidate)
        } else if prev_user_sys_candidate.is_some_and(|sym| sym.offset == 1) {
            prev_user_sys_candidate
        } else if plus1_candidate.is_some_and(|sym| {
            matches!(sym.base, SymbolicOffsetBase::PreLabel(_))
                || sym
                    .base_addr(&self.address_map)
                    .is_some_and(has_user_or_system_label)
                || prev_user_sys_candidate.is_none()
        }) {
            plus1_candidate
        } else {
            prev_user_sys_candidate
                .or(plus1_candidate)
                .or(prev_adj_auto_candidate)
        };

        if let Some(sym) = chosen {
            let default_is_global = site_loc.is_none() || (is_code_memory_site && sym.offset > 0);
            let expression = self.format_symbolic_offset_at(sym, site_loc, addressing);
            SymbolicOffsetSuggestion {
                expression,
                default_is_global,
            }
        } else {
            SymbolicOffsetSuggestion {
                expression: String::new(),
                default_is_global: site_loc.is_none() || is_code_memory_site,
            }
        }
    }

    /// Runs analysis (when `auto_analyze` is `true`) or disassembly and pushes one undoable batch.
    fn finalize_symbolic_mutation_batch(&mut self, mut commands: Vec<Command>) {
        if commands.is_empty() {
            return;
        }
        if self.settings.auto_analyze {
            let outcome = self.perform_analysis();
            commands.push(outcome.command);
        } else {
            let mut bases = BTreeSet::new();
            for cmd in &commands {
                match cmd {
                    Command::SetOperandOffset {
                        new_offset: Some(sym),
                        ..
                    }
                    | Command::SetAddressOffset {
                        new_offset: Some(sym),
                        ..
                    } => {
                        if let SymbolicOffsetBase::Location(loc) = sym.base {
                            bases.insert(loc);
                        }
                    }
                    _ => {}
                }
            }
            for base_loc in bases {
                let is_base_space = match base_loc {
                    Location::Offset(off) => self.address_map.region_at_offset(off).is_none(),
                    Location::External { space, .. } => space == ExternalSpace::Base,
                    Location::PreLabel(_) => false,
                };
                if is_base_space
                    && let Some(base_addr) = self.location_to_addr(base_loc)
                    && self.labels.get(&base_loc).is_none_or(Vec::is_empty)
                    && !self.excluded_addresses.contains(&base_addr)
                    && !self.user_excluded_addresses.contains(&base_loc)
                    && let Some(sys_vec) = self
                        .system_labels
                        .get(&base_addr)
                        .filter(|v| !v.is_empty())
                        .cloned()
                {
                    let old_label = self.labels.get(&base_loc).cloned();
                    let label_cmd = Command::SetLabel {
                        location: base_loc,
                        new_label: Some(sys_vec),
                        old_label,
                    };
                    label_cmd.apply(self);
                    commands.push(label_cmd);
                }
            }
            self.disassemble();
        }
        if commands.len() == 1
            && let Some(single) = commands.pop()
        {
            self.push_command(single);
        } else {
            self.push_command(Command::Batch(commands));
        }
    }

    /// Applies Tier 1 `operand_offset` updates at explicit [`Location`]s and appends undo commands.
    fn append_operand_offset_commands_at(
        &mut self,
        updates: &[SymbolicOffsetUpdate],
        commands: &mut Vec<Command>,
    ) {
        for &SymbolicOffsetUpdate {
            location: loc,
            offset: raw_new_offset,
        } in updates
        {
            let new_offset = raw_new_offset.filter(|sym| sym.offset != 0);
            let old_offset = self.annotations.get(loc).and_then(|e| e.operand_offset);
            let cmd = Command::SetOperandOffset {
                location: loc,
                new_offset,
                old_offset,
            };
            cmd.apply(self);
            commands.push(cmd);
        }
    }

    /// Applies Tier 2 `address_offset` updates at explicit [`Location`]s and appends undo commands.
    fn append_address_offset_commands_at(
        &mut self,
        updates: &[SymbolicOffsetUpdate],
        site_locs: &[Location],
        commands: &mut Vec<Command>,
    ) {
        let mut cleared_sites = BTreeSet::new();
        let mut candidate_set = BTreeSet::new();
        for &site in site_locs {
            candidate_set.insert(site);
            if let Some(pc) = site.offset()
                && let Some(pair) = self.split_table_pair_at_offset(pc)
            {
                candidate_set.insert(Location::Offset(pair.first_off));
                candidate_set.insert(Location::Offset(pair.second_off));
            }
        }
        let candidate_sites: Vec<Location> = candidate_set.into_iter().collect();

        for &SymbolicOffsetUpdate {
            location: target_loc,
            offset: raw_new_offset,
        } in updates
        {
            let target_addr_opt = self.location_to_addr(target_loc);
            let new_offset = raw_new_offset.filter(|sym| sym.offset != 0);

            if new_offset.is_some() {
                if let Some(old_vec) = self.labels.get(&target_loc).cloned()
                    && old_vec.iter().any(|l| l.kind == LabelKind::User)
                {
                    let retained_system: Vec<Label> = old_vec
                        .iter()
                        .filter(|l| l.kind == LabelKind::System)
                        .cloned()
                        .collect();
                    let clear_label_cmd = Command::SetLabel {
                        location: target_loc,
                        new_label: (!retained_system.is_empty()).then_some(retained_system),
                        old_label: Some(old_vec),
                    };
                    clear_label_cmd.apply(self);
                    commands.push(clear_label_cmd);
                }

                if let Some(target_addr) = target_addr_opt {
                    for &cand_loc in &candidate_sites {
                        if let Some(old_op_offset) = self
                            .annotations
                            .get(cand_loc)
                            .and_then(|e| e.operand_offset)
                            .filter(|sym| sym.matches_target(target_addr, &self.address_map))
                            && cleared_sites.insert(cand_loc)
                        {
                            let clear_tier1_cmd = Command::SetOperandOffset {
                                location: cand_loc,
                                new_offset: None,
                                old_offset: Some(old_op_offset),
                            };
                            clear_tier1_cmd.apply(self);
                            commands.push(clear_tier1_cmd);
                        }
                    }
                }
            }

            let old_offset = self
                .annotations
                .get(target_loc)
                .and_then(|e| e.address_offset);
            let set_addr_cmd = Command::SetAddressOffset {
                location: target_loc,
                new_offset,
                old_offset,
            };
            set_addr_cmd.apply(self);
            commands.push(set_addr_cmd);
        }
    }

    /// Applies Tier 1 per-site `operand_offset` updates at `Location`s, runs analysis when
    /// `auto_analyze` is enabled, and records one undoable batch.
    pub fn apply_operand_offsets_at(&mut self, updates: &[SymbolicOffsetUpdate]) {
        if updates.is_empty() {
            return;
        }
        let mut commands = Vec::with_capacity(updates.len() + 1);
        self.append_operand_offset_commands_at(updates, &mut commands);
        self.finalize_symbolic_mutation_batch(commands);
    }

    /// Applies Tier 1 per-site `operand_offset` updates, runs analysis when `auto_analyze` is enabled, and records one undoable batch.
    pub fn apply_operand_offsets(&mut self, updates: &[(Addr, Option<SymbolicOffset>)]) {
        let loc_updates: Vec<SymbolicOffsetUpdate> = updates
            .iter()
            .map(|&(addr, offset)| SymbolicOffsetUpdate {
                location: self.addr_to_location_fallback(addr),
                offset,
            })
            .collect();
        self.apply_operand_offsets_at(&loc_updates);
    }

    /// Applies Tier 2 global `address_offset` updates at `Location`s and clears shadowing Tier 1
    /// offsets across `site_locs`.
    pub fn apply_address_offsets_for_sites_at(
        &mut self,
        updates: &[SymbolicOffsetUpdate],
        site_locs: &[Location],
    ) {
        if updates.is_empty() {
            return;
        }
        let mut commands = Vec::with_capacity(updates.len() * 2 + site_locs.len() + 1);
        self.append_address_offset_commands_at(updates, site_locs, &mut commands);
        self.finalize_symbolic_mutation_batch(commands);
    }

    /// Applies Tier 2 global `address_offset` updates and clears shadowing Tier 1 offsets across `site_addrs`.
    pub fn apply_address_offsets_for_sites(
        &mut self,
        updates: &[(Addr, Option<SymbolicOffset>)],
        site_addrs: &[Addr],
    ) {
        let loc_updates: Vec<SymbolicOffsetUpdate> = updates
            .iter()
            .map(|&(addr, offset)| SymbolicOffsetUpdate {
                location: self.addr_to_location_fallback(addr),
                offset,
            })
            .collect();
        let loc_sites: Vec<Location> = site_addrs
            .iter()
            .map(|&addr| self.addr_to_location_fallback(addr))
            .collect();
        self.apply_address_offsets_for_sites_at(&loc_updates, &loc_sites);
    }

    /// Applies Tier 2 global `address_offset` updates and clears conflicting user labels and shadowing Tier 1 offsets at `site_addr`.
    pub fn apply_address_offsets(
        &mut self,
        updates: &[(Addr, Option<SymbolicOffset>)],
        site_addr: Option<Addr>,
    ) {
        self.apply_address_offsets_for_sites(updates, site_addr.as_slice());
    }

    /// Applies mixed Tier 1 `operand_offset` and Tier 2 `address_offset` updates at `Location`s
    /// in one undoable batch.
    pub fn apply_combined_symbolic_offsets_at(
        &mut self,
        operand_updates: &[SymbolicOffsetUpdate],
        address_updates: &[SymbolicOffsetUpdate],
        site_locs: &[Location],
    ) {
        if operand_updates.is_empty() && address_updates.is_empty() {
            return;
        }
        let mut commands =
            Vec::with_capacity(operand_updates.len() + address_updates.len() * 2 + 2);
        self.append_operand_offset_commands_at(operand_updates, &mut commands);
        self.append_address_offset_commands_at(address_updates, site_locs, &mut commands);
        self.finalize_symbolic_mutation_batch(commands);
    }

    /// Checks and plans a user label or Tier 2 symbolic offset submission at `target_loc`
    /// without mutating state.
    fn plan_user_label_or_address_offset_at(
        &self,
        target_loc: Location,
        address: Addr,
        name: &str,
        locality: LabelLocality,
        site_loc: Option<Location>,
    ) -> Result<LabelOrAddressOffsetPlan, String> {
        let trimmed = name.trim();
        if trimmed.contains(['+', '-']) {
            let scope = site_loc
                .and_then(Location::offset)
                .and_then(|off| self.enclosing_scope_for_offset(off))
                .or_else(|| {
                    target_loc
                        .offset()
                        .and_then(|off| self.enclosing_scope_for_offset(off))
                });
            let parsed = self.parse_symbolic_offset_input_at(
                site_loc,
                trimmed,
                address,
                OffsetAddressing::for_address(address),
                scope,
            )?;
            return Ok(LabelOrAddressOffsetPlan::AddressOffset(parsed));
        }

        let _ = self.normalize_and_validate_plain_user_label_at(target_loc, trimmed, locality)?;
        Ok(LabelOrAddressOffsetPlan::PlainLabel)
    }

    /// Checks a `LabelDialog` (`l`) or `r2000_set_label_name` submission at `target_loc` without
    /// mutating [`AppState`].
    ///
    /// # Errors
    ///
    /// Returns a diagnostic message if `name` is an invalid identifier, collides with an existing
    /// label at another location or a region `pre_label`, or fails symbolic offset parsing.
    pub fn validate_user_label_or_address_offset_at(
        &self,
        target_loc: Location,
        address: Addr,
        name: &str,
        locality: LabelLocality,
        site_loc: Option<Location>,
    ) -> Result<(), String> {
        self.plan_user_label_or_address_offset_at(target_loc, address, name, locality, site_loc)
            .map(|_| ())
    }

    /// Checks a `LabelDialog` (`l`) or `r2000_set_label_name` submission without mutating [`AppState`].
    ///
    /// # Errors
    ///
    /// Returns a diagnostic message if `name` is an invalid identifier, collides with an existing
    /// label at another location or a region `pre_label`, or fails symbolic offset parsing.
    ///
    /// # Examples
    ///
    /// ```
    /// use regenerator2000_core::state::{
    ///     Addr, AppState, Label, LabelKind, LabelLocality, LabelType, Location,
    /// };
    ///
    /// let mut state = AppState::new();
    /// state.labels.insert(
    ///     Location::external_base(Addr(0x00FB)),
    ///     vec![Label {
    ///         name: "zp_ptr".to_string(),
    ///         kind: LabelKind::User,
    ///         label_type: LabelType::ZeroPagePointer,
    ///     }],
    /// );
    ///
    /// // Valid plain identifier and valid Tier 2 symbolic offset expression:
    /// assert!(state.validate_user_label_or_address_offset(Addr(0x00FC), "ptr_hi", LabelLocality::Global, None).is_ok());
    /// assert!(state.validate_user_label_or_address_offset(Addr(0x00FC), "zp_ptr + 1", LabelLocality::Global, None).is_ok());
    ///
    /// // Rejects corrupt plain-label syntax and duplicate label names:
    /// assert!(state.validate_user_label_or_address_offset(Addr(0x00FC), "(corrupt)", LabelLocality::Global, None).is_err());
    /// assert!(state.validate_user_label_or_address_offset(Addr(0x00FC), "zp_ptr", LabelLocality::Global, None).is_err());
    /// ```
    pub fn validate_user_label_or_address_offset(
        &self,
        address: Addr,
        name: &str,
        locality: LabelLocality,
        site_addr: Option<Addr>,
    ) -> Result<(), String> {
        let target_loc = self.addr_to_location_fallback(address);
        let site_loc = site_addr.map(|sa| self.addr_to_location_fallback(sa));
        self.validate_user_label_or_address_offset_at(target_loc, address, name, locality, site_loc)
    }

    /// Applies or clears a user label or Tier 2 `address_offset` at `target_loc` with mutual
    /// exclusion.
    ///
    /// # Errors
    ///
    /// Returns a diagnostic message without mutating state if `name` fails expression parsing,
    /// contains invalid plain-label characters, or duplicates an existing label name.
    pub fn apply_user_label_or_address_offset_at(
        &mut self,
        target_loc: Location,
        address: Addr,
        name: &str,
        locality: LabelLocality,
        site_loc: Option<Location>,
    ) -> Result<Option<SymbolicOffset>, String> {
        match self
            .plan_user_label_or_address_offset_at(target_loc, address, name, locality, site_loc)?
        {
            LabelOrAddressOffsetPlan::AddressOffset(parsed) => {
                self.apply_address_offsets_for_sites_at(
                    &[SymbolicOffsetUpdate {
                        location: target_loc,
                        offset: parsed,
                    }],
                    site_loc.as_slice(),
                );
                Ok(parsed)
            }
            LabelOrAddressOffsetPlan::PlainLabel => {
                let label_cmd =
                    self.create_set_user_label_command_at(target_loc, name, locality)?;
                let mut commands = Vec::with_capacity(3);
                label_cmd.apply(self);
                commands.push(label_cmd);

                if let Some(old_offset) = self
                    .annotations
                    .get(target_loc)
                    .and_then(|e| e.address_offset)
                {
                    let clear_offset_cmd = Command::SetAddressOffset {
                        location: target_loc,
                        new_offset: None,
                        old_offset: Some(old_offset),
                    };
                    clear_offset_cmd.apply(self);
                    commands.push(clear_offset_cmd);
                }

                self.finalize_symbolic_mutation_batch(commands);
                Ok(None)
            }
        }
    }

    /// Applies or clears a user label or Tier 2 `address_offset` at `address` with mutual exclusion.
    ///
    /// # Errors
    ///
    /// Returns a diagnostic message without mutating state if `name` fails expression parsing,
    /// contains invalid plain-label characters, or duplicates an existing label name.
    pub fn apply_user_label_or_address_offset(
        &mut self,
        address: Addr,
        name: &str,
        locality: LabelLocality,
        site_addr: Option<Addr>,
    ) -> Result<Option<SymbolicOffset>, String> {
        let target_loc = self.addr_to_location_fallback(address);
        let site_loc = site_addr.map(|sa| self.addr_to_location_fallback(sa));
        self.apply_user_label_or_address_offset_at(target_loc, address, name, locality, site_loc)
    }

    /// Resolves a stopped VICE `pc` against non-`disallow_outward` candidates using `live_mem`
    /// starting at `live_mem_start`.
    #[must_use]
    pub fn resolve_vice_pc_from_memory(
        &self,
        pc: Addr,
        live_mem_start: u16,
        live_mem: &[u8],
    ) -> VicePcResolution {
        #[derive(Clone, Copy)]
        struct ScoredCandidate {
            matched: usize,
            total: usize,
            offset: usize,
        }

        let candidates = self.address_map.vice_pc_candidates(pc, self.raw_data.len());
        match candidates.as_slice() {
            [] => VicePcResolution::Unmapped,
            &[candidate] => VicePcResolution::Unique(candidate.offset),
            _ => {
                let pc_mem_idx =
                    pc.0.checked_sub(live_mem_start)
                        .map(usize::from)
                        .filter(|&idx| idx < live_mem.len());

                let mut scored: Vec<ScoredCandidate> = Vec::new();
                if let Some(pc_idx) = pc_mem_idx {
                    let live_pc_byte = live_mem[pc_idx];
                    for candidate in &candidates {
                        let cand_offset = candidate.offset;
                        if self.raw_data.get(cand_offset) != Some(&live_pc_byte) {
                            continue;
                        }
                        // Clamp the +/-32-byte RAM similarity window strictly inside each candidate
                        // region's half-open `span_bounds` so adjacent overlays or Base Space bytes
                        // never inflate or corrupt a region's score.
                        let span_bounds = self
                            .address_map
                            .span_bounds_at(cand_offset, self.raw_data.len());
                        let mut matched = 0usize;
                        let mut total = 0usize;
                        for delta in -32isize..=32isize {
                            let Some(off) = cand_offset.checked_add_signed(delta) else {
                                continue;
                            };
                            if !span_bounds.contains(&off) {
                                continue;
                            }
                            let Some(mem_idx) = pc_idx.checked_add_signed(delta) else {
                                continue;
                            };
                            if let (Some(&raw_b), Some(&mem_b)) =
                                (self.raw_data.get(off), live_mem.get(mem_idx))
                            {
                                total += 1;
                                if raw_b == mem_b {
                                    matched += 1;
                                }
                            }
                        }
                        // Require at least 50% matching bytes across the clamped window.
                        if total > 0 && matched * 2 >= total {
                            scored.push(ScoredCandidate {
                                matched,
                                total,
                                offset: cand_offset,
                            });
                        }
                    }
                }

                let cmp_ratio = |a: &ScoredCandidate, b: &ScoredCandidate| {
                    (a.matched * b.total)
                        .cmp(&(b.matched * a.total))
                        .then_with(|| a.matched.cmp(&b.matched))
                };
                if let Some(&best) = scored.iter().max_by(|a, b| cmp_ratio(a, b)) {
                    let winners: Vec<usize> = scored
                        .into_iter()
                        .filter(|entry| cmp_ratio(entry, &best) == Ordering::Equal)
                        .map(|entry| entry.offset)
                        .collect();
                    if winners.len() == 1 {
                        return VicePcResolution::Unique(winners[0]);
                    }
                }

                let names: Vec<String> = candidates
                    .iter()
                    .map(|candidate| match candidate.space {
                        TargetSpace::Base => "Base".to_string(),
                        TargetSpace::Region(rid) => format!("R{}", rid.0),
                    })
                    .collect();
                VicePcResolution::Ambiguous {
                    status: format!("Ambiguous PC (${:04X}: {})", pc.0, names.join(" / ")),
                }
            }
        }
    }
}

/// Outcome of resolving a paused VICE CPU `PC` against Base Space and overlay regions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VicePcResolution {
    /// `PC` does not lie in Base Space or any non-`disallow_outward` region.
    Unmapped,
    /// Exactly one candidate or a unique top RAM-byte score identified this file offset.
    Unique(usize),
    /// Two or more candidates matched `PC` without a unique RAM-byte winner.
    Ambiguous {
        /// Status summary formatted as `"Ambiguous PC ($XXXX: R1 / R2)"`.
        status: String,
    },
}

/// Exact offsets and addresses for a 2-byte pair inside a `LoHiAddress` / `HiLoAddress` table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SplitTablePair {
    /// Byte offset of the first half (`lo` for `LoHiAddress`, `hi` for `HiLoAddress`).
    pub first_off: usize,
    /// Byte offset of the second half (`hi` for `LoHiAddress`, `lo` for `HiLoAddress`).
    pub second_off: usize,
    /// Runtime address of the first half.
    pub first_addr: Addr,
    /// Runtime address of the second half.
    pub second_addr: Addr,
    /// Combined 16-bit target address formed by the pair's bytes.
    pub raw_target: Addr,
}

/// Result of running static analysis via [`AppState::perform_analysis`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnalysisOutcome {
    /// Undoable [`Command::SetAnalysisData`] recording the diff.
    pub command: Command,
    /// User-facing status summary string.
    pub status_message: String,
}

/// Checked outcome of [`AppState::plan_user_label_or_address_offset_at`].
enum LabelOrAddressOffsetPlan {
    AddressOffset(Option<SymbolicOffset>),
    PlainLabel,
}

#[derive(Debug)]
struct CachedBaseLookup {
    token: String,
    site_loc: Option<Location>,
    scope: Option<OffsetSpan>,
    result: Result<(SymbolicOffsetBase, Addr), String>,
}

/// Memoizes `(base_token, current_scope) -> Addr` across multi-address range evaluations
/// so scanning a `K`-entry table or struct range against `L` project labels runs in
/// `O(L + K log S)` rather than `O(K * L)`.
#[derive(Debug, Default)]
pub(crate) struct SymbolicBaseCache {
    last: Option<CachedBaseLookup>,
}

/// Strips surrounding whitespace and any balanced outer `(...)` wrapper pairs from `input`.
#[must_use]
fn strip_balanced_parens(input: &str) -> &str {
    let mut s = input.trim();
    while let Some(inner) = s.strip_prefix('(').and_then(|rest| rest.strip_suffix(')')) {
        let mut depth = 0i32;
        let mut balanced = true;
        for ch in inner.chars() {
            match ch {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth < 0 {
                        balanced = false;
                        break;
                    }
                }
                _ => {}
            }
        }
        if balanced && depth == 0 {
            s = inner.trim();
        } else {
            break;
        }
    }
    s
}

/// Parses an unsigned displacement literal (`$hex`, `0xhex`, or decimal) and its [`OffsetRadix`].
fn parse_unsigned_offset_literal(raw: &str) -> Result<(u32, OffsetRadix), String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Missing displacement magnitude".to_string());
    }
    if let Some(hex) = trimmed.strip_prefix('$') {
        let val = u32::from_str_radix(hex, 16)
            .map_err(|_| format!("Invalid hexadecimal displacement '{trimmed}'"))?;
        return Ok((val, OffsetRadix::Hex));
    }
    if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        let val = u32::from_str_radix(hex, 16)
            .map_err(|_| format!("Invalid hexadecimal displacement '{trimmed}'"))?;
        return Ok((val, OffsetRadix::Hex));
    }
    if !trimmed.bytes().next().is_some_and(|b| b.is_ascii_digit()) {
        return Err(format!("Invalid displacement '{trimmed}'"));
    }
    let val: u32 = trimmed
        .parse()
        .map_err(|_| format!("Invalid decimal displacement '{trimmed}'"))?;
    Ok((val, OffsetRadix::Decimal))
}

#[cfg(test)]
mod tests {
    use super::super::types::{Assembler, ExternalXRefs, LabelType, System};
    use super::*;
    use std::fs;

    #[test]
    fn test_default_settings() {
        let settings = DocumentSettings::default();
        assert_eq!(settings.max_arrow_columns, 6);
        assert!(settings.brk_single_byte);
        assert!(!settings.patch_brk);
    }

    #[test]
    fn test_perform_analysis_preserves_user_labels() {
        let mut app_state = AppState::new();
        app_state.set_origin(Addr(0xC000));
        app_state.raw_data = vec![0x20, 0x10, 0xC0, 0xEA, 0xEA, 0xEA, 0x60];
        app_state.block_types = vec![BlockType::Code; 7];
        app_state.disassemble();

        // Add a user label
        app_state
            .labels
            .entry(Location::Offset(0))
            .or_default()
            .push(Label {
                name: "my_routine".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::UserDefined,
            });

        app_state.perform_analysis();

        // User label should still be there
        let labels_at_c000 = app_state
            .labels
            .get(&Location::Offset(0))
            .expect("user label should exist at $C000");
        let has_user = labels_at_c000
            .iter()
            .any(|l| l.name == "my_routine" && l.kind == LabelKind::User);
        assert!(has_user, "User label 'my_routine' should be preserved");
    }

    #[test]
    fn test_perform_analysis_preserves_system_labels() {
        let mut app_state = AppState::new();
        app_state.set_origin(Addr(0xC000));
        app_state.raw_data = vec![0xA9, 0x00, 0x85, 0xFB, 0x60];
        app_state.block_types = vec![BlockType::Code; 5];
        app_state.disassemble();

        // Add a system label (simulating loaded from assets)
        app_state
            .labels
            .entry(Location::external_base(Addr(0x00FB)))
            .or_default()
            .push(Label {
                name: "SYS_LABEL".to_string(),
                kind: LabelKind::System,
                label_type: LabelType::Field,
            });

        app_state.perform_analysis();

        // System label should still be preserved
        let labels_at_fb = app_state
            .labels
            .get(&Location::external_base(Addr(0x00FB)))
            .expect("system label should exist at $00FB");
        let has_system = labels_at_fb
            .iter()
            .any(|l| l.name == "SYS_LABEL" && l.kind == LabelKind::System);
        assert!(has_system, "System label should be preserved");
    }

    #[test]
    fn test_load_system_assets_respects_exclude_labels() {
        let mut app_state = AppState::new();
        app_state.settings.system = System::from("Commodore 64".to_string());
        app_state.settings.exclude_well_known_labels = true;

        app_state.load_system_assets();

        let d020 = Addr(0xD020);
        assert!(app_state.excluded_addresses.contains(&d020));
        assert!(
            !app_state
                .labels
                .contains_key(&Location::external_base(d020)),
            "Label for D020 should be excluded"
        );
    }

    #[test]
    fn test_file_info_empty() {
        let mut app_state = AppState::new();
        let info = app_state.file_info();
        assert_eq!(info.start_addr, Addr(0x0801));
        assert_eq!(info.end_addr, Addr(0x0801));
        assert_eq!(info.size, 0);
        assert_eq!(info.entry_point, None);
        assert!(!info.is_packed);
        assert_eq!(info.packer_name, None);

        app_state.settings.system = System::Vic20;
        let vic_info = app_state.file_info();
        assert_eq!(vic_info.start_addr, Addr(0x1001));
        assert_eq!(vic_info.end_addr, Addr(0x1001));
    }

    #[test]
    fn test_perform_analysis_undo_restores_exact_labels() {
        let mut app_state = AppState::new();
        app_state.set_origin(Addr(0xC000));
        // JSR $C005 ; NOP ; NOP ; RTS
        app_state.raw_data = vec![0x20, 0x05, 0xC0, 0xEA, 0xEA, 0x60];
        app_state.block_types = vec![BlockType::Code; 6];
        // Pre-existing stale auto label at $C003 that analyze() will remove
        app_state.labels.insert(
            Location::Offset(3),
            vec![Label {
                name: "s_c003".to_string(),
                kind: LabelKind::Auto,
                label_type: LabelType::Subroutine,
            }],
        );
        let original_labels = app_state.labels.clone();

        let outcome = app_state.perform_analysis();
        app_state.push_command(outcome.command);
        assert!(app_state.labels.contains_key(&Location::Offset(5)));
        assert!(!app_state.labels.contains_key(&Location::Offset(3)));

        app_state.undo_last_command();
        assert_eq!(app_state.labels, original_labels);
        assert!(!app_state.labels.contains_key(&Location::Offset(5)));
    }

    #[test]
    fn test_file_info_unpacked_without_sys_stub() {
        let mut app_state = AppState::new();
        app_state.set_origin(Addr(0x0801));
        app_state.entry_point = Some(Addr(0x8100));
        app_state.raw_data = vec![0xEA; 100];
        let info = app_state.file_info();
        assert_eq!(info.start_addr, Addr(0x0801));
        assert_eq!(info.entry_point, Some(Addr(0x8100)));
        assert!(!info.is_packed);
        assert_eq!(info.packer_name, None);
    }

    #[test]
    fn test_file_info_with_sys_stub() {
        let mut app_state = AppState::new();
        app_state.set_origin(Addr(0x0801));
        // 10 SYS 2061 (header: $0801: 0E 08 0A 00 9E 20 32 30 36 31 00 00 00)
        app_state.raw_data = vec![
            0x0E, 0x08, 0x0A, 0x00, 0x9E, 0x20, 0x32, 0x30, 0x36, 0x31, 0x00, 0x00, 0x00,
        ];
        let info = app_state.file_info();
        assert_eq!(info.start_addr, Addr(0x0801));
        assert_eq!(info.end_addr, Addr(0x080D));
        assert_eq!(info.size, 13);
        assert_eq!(info.entry_point, Some(Addr(2061)));
        assert!(!info.is_packed);
    }

    #[test]
    fn test_file_info_full_64k() {
        let mut app_state = AppState::new();
        app_state.set_origin(Addr(0x0000));
        app_state.raw_data = vec![0xEA; 65536];
        let info = app_state.file_info();
        assert_eq!(info.start_addr, Addr(0x0000));
        assert_eq!(info.end_addr, Addr(0xFFFF));
        assert_eq!(info.size, 65536);
    }

    #[test]
    fn test_is_external_full_64k() {
        let mut app_state = AppState::new();
        app_state.set_origin(Addr(0x0000));
        app_state.raw_data = vec![0xEA; 65536];
        assert!(!app_state.is_external(Addr(0x0000)));
        assert!(!app_state.is_external(Addr(0x0810)));
        assert!(!app_state.is_external(Addr(0xFFFF)));
    }

    #[test]
    fn file_info_packer_name_unchanged_for_corpus_samples() {
        use std::path::Path;

        let samples: &[(&str, Option<&str>)] = &[
            ("c64_mule.dali.prg", Some("Dali")),
            ("c64_mule.exo3.prg", Some("Exomizer 3.0")),
            ("c64_mule.pucrunch.prg", Some("PUCrunch")),
            ("c64_mule.tscrunch_x.prg", Some("TSCrunch v1.3+")),
            ("c64_CopperBooze.byte_boozer2.prg", Some("ByteBoozer")),
            ("c64_traveller.tiny_crunch.prg", Some("TinyCrunch")),
            ("c64_boo_alz64.prg", Some("ALZ64/Quiss")),
            ("c64_wavehero_alz64.prg", Some("ALZ64/Kabuto")),
            ("c64_8_bit_ball.meanteam_cruncher.prg", None),
            ("c64_goblin.unk.prg", None),
        ];

        let fixture_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/6502");
        for &(filename, expected_packer) in samples {
            let prg =
                fs::read(fixture_dir.join(filename)).unwrap_or_else(|e| panic!("{filename}: {e}"));
            let load_addr = u16::from_le_bytes([prg[0], prg[1]]);
            let mut app_state = AppState::new();
            app_state.set_origin(Addr(load_addr));
            app_state.raw_data = prg[2..].to_vec();

            let info = app_state.file_info();
            assert_eq!(
                info.packer_name, expected_packer,
                "{filename}: unexpected packer_name"
            );
            assert_eq!(
                info.is_packed,
                expected_packer.is_some(),
                "{filename}: unexpected is_packed"
            );
        }
    }

    #[test]
    fn file_info_does_not_allocate_per_spec() {
        use std::alloc::{GlobalAlloc, Layout, System as StdAlloc};
        use std::cell::Cell;

        struct CountingAlloc;

        thread_local! {
            static TRACKING: Cell<bool> = const { Cell::new(false) };
            static ALLOCS: Cell<usize> = const { Cell::new(0) };
        }

        // SAFETY: Delegates directly to `std::alloc::System`; only increments a thread-local
        // `Cell<usize>` counter when `TRACKING` is enabled on the current thread.
        unsafe impl GlobalAlloc for CountingAlloc {
            unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
                TRACKING.with(|t| {
                    if t.get() {
                        ALLOCS.with(|a| a.set(a.get().saturating_add(1)));
                    }
                });
                unsafe { StdAlloc.alloc(layout) }
            }

            unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
                unsafe { StdAlloc.dealloc(ptr, layout) }
            }
        }

        #[global_allocator]
        static GLOBAL: CountingAlloc = CountingAlloc;

        fn count_allocations<F: FnOnce() -> R, R>(f: F) -> (R, usize) {
            ALLOCS.with(|a| a.set(0));
            TRACKING.with(|t| t.set(true));
            let result = f();
            TRACKING.with(|t| t.set(false));
            let count = ALLOCS.with(Cell::get);
            (result, count)
        }

        let spec_count = registry::PACKERS.len();
        assert!(spec_count >= 21);

        // 1. Direct `registry::detect` across all registered specs on an unpacked 64 KB image performs
        // zero heap allocations.
        let mem = vec![0xEAu8; 0x10000];
        let image = LoadedImage::new(&mem, 0x0801, 0x2000, TargetMachine::C64);
        let (matched, detect_allocs) = count_allocations(|| registry::detect(&image));
        assert!(matched.is_none());
        assert_eq!(
            detect_allocs, 0,
            "registry::detect across {spec_count} specs must perform 0 heap allocations"
        );

        // 2. `AppState::file_info()` allocates only the single 64 KB working buffer (1 allocation),
        // and never allocates per spec.
        let mut app_state = AppState::new();
        app_state.set_origin(Addr(0x0801));
        app_state.raw_data = vec![0xEA; 512];
        app_state.entropy = Some(app_state.entropy());

        let (info, file_info_allocs) = count_allocations(|| app_state.file_info());
        assert!(!info.is_packed);
        assert!(
            file_info_allocs <= 1,
            "file_info() allocated {file_info_allocs} times (expected <= 1 across {spec_count} specs)"
        );
    }

    #[test]
    fn file_info_cartridge_detection_c64_guard_and_zero_alloc() {
        // 1. CBM80 buffer at $8000 with entry_point == None.
        let mut cbm80_buf = vec![0xEA; 64];
        cbm80_buf[0] = 0x20;
        cbm80_buf[1] = 0x80; // cold = $8020
        cbm80_buf[2] = 0x30;
        cbm80_buf[3] = 0x80; // warm = $8030
        cbm80_buf[4..9].copy_from_slice(b"\xC3\xC2\xCD\x38\x30");

        let mut c64_cbm80 = AppState::new();
        c64_cbm80.settings.system = System::C64;
        c64_cbm80.set_origin(Addr(0x8000));
        c64_cbm80.raw_data = cbm80_buf.clone();
        assert_eq!(
            c64_cbm80.file_info().entry_point,
            Some(Addr(0x8020)),
            "C64 system should surface CBM80 cold-start entry point when entry_point is None"
        );

        // 2. Ultimax 8 KiB buffer at $E000 with entry_point == None.
        let mut ultimax_buf = vec![0xEA; 0x2000];
        let vec_start = ultimax_buf.len() - 6;
        ultimax_buf[vec_start..].copy_from_slice(&[0x00, 0xE2, 0x00, 0xE1, 0x00, 0xE3]);

        let mut c64_ultimax = AppState::new();
        c64_ultimax.settings.system = System::C64;
        c64_ultimax.set_origin(Addr(0xE000));
        c64_ultimax.raw_data = ultimax_buf.clone();
        assert_eq!(
            c64_ultimax.file_info().entry_point,
            Some(Addr(0xE100)),
            "C64 system should surface Ultimax RESET vector when entry_point is None"
        );

        // 3. Non-C64 systems must NOT trigger C64 cartridge fallback.
        for non_c64 in [System::Vic20, System::C128, System::Plus4] {
            let mut state_cbm80 = AppState::new();
            state_cbm80.settings.system = non_c64.clone();
            state_cbm80.set_origin(Addr(0x8000));
            state_cbm80.raw_data = cbm80_buf.clone();
            assert_eq!(
                state_cbm80.file_info().entry_point,
                None,
                "non-C64 system {non_c64:?} must not trigger CBM80 fallback"
            );

            let mut state_ultimax = AppState::new();
            state_ultimax.settings.system = non_c64.clone();
            state_ultimax.set_origin(Addr(0xE000));
            state_ultimax.raw_data = ultimax_buf.clone();
            assert_eq!(
                state_ultimax.file_info().entry_point,
                None,
                "non-C64 system {non_c64:?} must not trigger Ultimax fallback"
            );
        }
    }

    #[test]
    fn load_system_assets_clears_and_skips_kernal_comments_when_kernal_disabled() {
        let mut state = AppState::new();
        state.settings.system = System::C64;
        state.load_system_assets();

        assert!(
            state
                .annotations
                .get(Location::external_base(Addr(0xFFD2)))
                .and_then(|e| e.system_comment.as_deref())
                .is_some(),
            "C64 KERNAL comment at $FFD2 must load by default"
        );
        assert!(
            state
                .system_labels
                .values()
                .flatten()
                .any(|l| l.name.starts_with("KERNAL_")),
            "KERNAL system labels must load by default"
        );

        state
            .settings
            .enabled_features
            .insert("KERNAL".to_string(), false);
        state.load_system_assets();

        assert_eq!(
            state
                .annotations
                .get(Location::external_base(Addr(0xFFD2)))
                .and_then(|e| e.system_comment.as_deref()),
            None,
            "disabling KERNAL must clear prior $FFD2 system comment"
        );
        assert_eq!(
            state
                .annotations
                .get(Location::external_base(Addr(0xFFFC)))
                .and_then(|e| e.system_comment.as_deref()),
            Some("Hardware Reset"),
            "disabling KERNAL must preserve $FFFC hardware vector comment"
        );
        assert!(
            !state
                .system_labels
                .values()
                .flatten()
                .any(|l| l.name.starts_with("KERNAL_")),
            "disabling KERNAL must suppress KERNAL system labels"
        );

        // Non-C64 machines with I/O registers in `$C000-$FFF9` (such as C128 VIC-IIe `$D000`)
        // must keep hardware register comments when `KERNAL` is disabled.
        let mut c128 = AppState::new();
        c128.settings.system = System::C128;
        c128.settings
            .enabled_features
            .insert("KERNAL".to_string(), false);
        c128.load_system_assets();
        assert_eq!(
            c128.annotations
                .get(Location::external_base(Addr(0xD000)))
                .and_then(|e| e.system_comment.as_deref()),
            Some("Sprite 0 X Pos"),
            "disabling KERNAL on C128 must preserve $D000 I/O register comments"
        );
    }

    #[test]
    fn test_create_set_comment_command() {
        let mut app_state = AppState::new();
        let addr = Addr(0x1000);
        let loc = app_state.addr_to_location_fallback(addr);

        let set_cmd =
            app_state.create_set_comment_command(addr, Some("side note"), CommentKind::Side);
        assert_eq!(
            set_cmd,
            Command::SetUserSideComment {
                location: loc,
                new_comment: Some("side note".to_string()),
                old_comment: None,
            }
        );
        set_cmd.apply(&mut app_state);

        // Clearing via empty or whitespace-only string normalizes `new_comment` to `None`
        let clear_cmd = app_state.create_set_comment_command(addr, Some("   "), CommentKind::Side);
        assert_eq!(
            clear_cmd,
            Command::SetUserSideComment {
                location: loc,
                new_comment: None,
                old_comment: Some("side note".to_string()),
            }
        );
        clear_cmd.apply(&mut app_state);
        assert!(app_state.annotations.get(loc).is_none());
    }

    #[test]
    fn test_mutual_exclusion_user_label_and_address_offset_multi_step_undo_redo() {
        use super::super::types::{XRef, XRefKind};

        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        // $1000: STA $FB (85 FB), $1002: STA $FC (85 FC)
        state.raw_data = vec![0x85, 0xFB, 0x85, 0xFC];
        state.block_types = vec![BlockType::Code; 4];
        let loc_fb = Location::external_base(Addr(0x00FB));
        let loc_fc = Location::external_base(Addr(0x00FC));
        state.labels.insert(
            loc_fb,
            vec![Label {
                name: "zp_ptr".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::UserDefined,
            }],
        );
        // Establish baseline Step 0 before recording undoable transitions.
        state.perform_analysis();
        state.undo_stack = UndoStack::new();

        let operand_at_1002 = |s: &AppState| -> String {
            s.disassembly
                .iter()
                .find(|l| l.external_label_address.is_none() && l.address == Addr(0x1002))
                .expect("$1002 instruction must exist")
                .operand
                .clone()
        };
        let has_preamble_fc = |s: &AppState| -> bool {
            s.external_label_definitions(ExternalXRefs::Omit)
                .iter()
                .any(|l| l.external_label_address == Some(Addr(0x00FC)))
        };

        let assert_step_0 = |s: &AppState, label: &str| {
            let fc_labels = s.labels.get(&loc_fc).expect(label);
            assert_eq!(fc_labels[0].name, "zpa_FC", "{label}");
            assert_eq!(fc_labels[0].kind, LabelKind::Auto, "{label}");
            assert!(
                s.annotations
                    .get(loc_fc)
                    .and_then(|e| e.address_offset)
                    .is_none(),
                "{label}"
            );
            assert_eq!(
                s.cross_refs
                    .get(&loc_fb)
                    .expect("cross-references for $00FB should exist"),
                &vec![XRef::new_with_offset(Addr(0x1000), 0, XRefKind::Write)],
                "{label}"
            );
            assert_eq!(
                s.cross_refs
                    .get(&loc_fc)
                    .expect("cross-references for $00FC should exist"),
                &vec![XRef::new_with_offset(Addr(0x1002), 2, XRefKind::Write)],
                "{label}"
            );
            assert!(has_preamble_fc(s), "{label}");
            assert_eq!(operand_at_1002(s), "zpa_FC", "{label}");
        };

        let assert_step_1 = |s: &AppState, label: &str| {
            let fc_labels = s.labels.get(&loc_fc).expect(label);
            assert_eq!(fc_labels[0].name, "temp_fc", "{label}");
            assert_eq!(fc_labels[0].kind, LabelKind::User, "{label}");
            assert!(
                s.annotations
                    .get(loc_fc)
                    .and_then(|e| e.address_offset)
                    .is_none(),
                "{label}"
            );
            assert_eq!(
                s.cross_refs
                    .get(&loc_fc)
                    .expect("cross-references for $00FC should exist"),
                &vec![XRef::new_with_offset(Addr(0x1002), 2, XRefKind::Write)],
                "{label}"
            );
            assert!(has_preamble_fc(s), "{label}");
            assert_eq!(operand_at_1002(s), "temp_fc", "{label}");
        };

        let expected_sym = SymbolicOffset {
            base: SymbolicOffsetBase::Location(loc_fb),
            offset: 1,
            radix: OffsetRadix::Decimal,
        };
        let assert_step_2 = |s: &AppState, label: &str| {
            assert!(
                !s.labels.contains_key(&loc_fc),
                "{label}: user label must be cleared before perform_analysis"
            );
            assert_eq!(
                s.annotations.get(loc_fc).and_then(|e| e.address_offset),
                Some(expected_sym),
                "{label}"
            );
            assert_eq!(
                s.cross_refs
                    .get(&loc_fb)
                    .expect("cross-references for $00FB should exist"),
                &vec![
                    XRef::new_with_offset(Addr(0x1000), 0, XRefKind::Write),
                    XRef::new_with_offset(Addr(0x1002), 2, XRefKind::Write),
                ],
                "{label}"
            );
            assert!(!s.cross_refs.contains_key(&loc_fc), "{label}");
            assert!(!has_preamble_fc(s), "{label}");
            assert_eq!(operand_at_1002(s), "zp_ptr + 1", "{label}");
        };

        let assert_step_3 = |s: &AppState, label: &str| {
            let fc_labels = s.labels.get(&loc_fc).expect(label);
            assert_eq!(fc_labels[0].name, "ptr_hi", "{label}");
            assert_eq!(fc_labels[0].kind, LabelKind::User, "{label}");
            assert!(
                s.annotations
                    .get(loc_fc)
                    .and_then(|e| e.address_offset)
                    .is_none(),
                "{label}"
            );
            assert_eq!(
                s.cross_refs
                    .get(&loc_fb)
                    .expect("cross-references for $00FB should exist"),
                &vec![XRef::new_with_offset(Addr(0x1000), 0, XRefKind::Write)],
                "{label}"
            );
            assert_eq!(
                s.cross_refs
                    .get(&loc_fc)
                    .expect("cross-references for $00FC should exist"),
                &vec![XRef::new_with_offset(Addr(0x1002), 2, XRefKind::Write)],
                "{label}"
            );
            assert!(has_preamble_fc(s), "{label}");
            assert_eq!(operand_at_1002(s), "ptr_hi", "{label}");
        };

        // Checkpoint 0 (Baseline)
        assert_step_0(&state, "Checkpoint 0");

        // Step 1: Set User label "temp_fc" at $00FC
        state
            .apply_user_label_or_address_offset(
                Addr(0x00FC),
                "temp_fc",
                LabelLocality::Global,
                None,
            )
            .expect("label/offset operation should succeed");
        assert_step_1(&state, "Step 1");

        // Step 2: Apply Tier 2 address_offset ("zp_ptr + 1") at $00FC
        let applied_sym = state
            .apply_user_label_or_address_offset(
                Addr(0x00FC),
                "zp_ptr + 1",
                LabelLocality::Global,
                None,
            )
            .expect("label/offset operation should succeed");
        assert_eq!(applied_sym, Some(expected_sym));
        assert_step_2(&state, "Step 2");

        // Step 3: Apply plain User label "ptr_hi" at $00FC (clears Tier 2 address_offset)
        state
            .apply_user_label_or_address_offset(Addr(0x00FC), "ptr_hi", LabelLocality::Global, None)
            .expect("setting plain user label should succeed");
        assert_step_3(&state, "Step 3");

        // Step 4: Clear User label "" at $00FC (regenerates Auto zpa_FC, no ghost offset)
        state
            .apply_user_label_or_address_offset(Addr(0x00FC), "", LabelLocality::Global, None)
            .expect("clearing user label should succeed");
        assert_step_0(&state, "Step 4");

        // 4 consecutive Undo calls: 4 -> 3 -> 2 -> 1 -> 0
        state.undo_last_command();
        assert_step_3(&state, "Undo 4 -> 3");
        state.undo_last_command();
        assert_step_2(&state, "Undo 3 -> 2");
        state.undo_last_command();
        assert_step_1(&state, "Undo 2 -> 1");
        state.undo_last_command();
        assert_step_0(&state, "Undo 1 -> 0");

        // 4 consecutive Redo calls: 0 -> 1 -> 2 -> 3 -> 4
        state.redo_last_command();
        assert_step_1(&state, "Redo 0 -> 1");
        state.redo_last_command();
        assert_step_2(&state, "Redo 1 -> 2");
        state.redo_last_command();
        assert_step_3(&state, "Redo 2 -> 3");
        state.redo_last_command();
        assert_step_0(&state, "Redo 3 -> 4");
    }

    #[test]
    fn test_apply_global_address_offset_from_site_clears_shadowing_tier1_operand_offset() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        // $1000: STA $FB (85 FB), $1002: STA $FC (85 FC)
        state.raw_data = vec![0x85, 0xFB, 0x85, 0xFC];
        state.block_types = vec![BlockType::Code; 4];
        let loc_fa = Location::external_base(Addr(0x00FA));
        let loc_fb = Location::external_base(Addr(0x00FB));
        let loc_fc = Location::external_base(Addr(0x00FC));
        let loc_fd = Location::external_base(Addr(0x00FD));
        let loc_1000 = Location::Offset(0);
        let loc_1002 = Location::Offset(2);
        state.labels.insert(
            loc_fa,
            vec![Label {
                name: "alt_base".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::UserDefined,
            }],
        );
        state.labels.insert(
            loc_fb,
            vec![Label {
                name: "zp_ptr".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::UserDefined,
            }],
        );
        state.perform_analysis();
        state.undo_stack = UndoStack::new();

        let tier1_sym = SymbolicOffset {
            base: SymbolicOffsetBase::Location(loc_fa),
            offset: 2,
            radix: OffsetRadix::Decimal,
        };
        state.apply_operand_offsets(&[(Addr(0x1002), Some(tier1_sym))]);
        let op_1002 = state
            .disassembly
            .iter()
            .find(|l| l.address == Addr(0x1002))
            .expect("disassembly line at $1002 should exist");
        assert_eq!(op_1002.operand, "alt_base + 2");

        // Apply Tier 2 address_offset on $00FC from site_addr = Some($1002)
        let tier2_sym = SymbolicOffset {
            base: SymbolicOffsetBase::Location(loc_fb),
            offset: 1,
            radix: OffsetRadix::Decimal,
        };
        state.apply_address_offsets(&[(Addr(0x00FC), Some(tier2_sym))], Some(Addr(0x1002)));

        assert!(
            state
                .annotations
                .get(loc_1002)
                .and_then(|e| e.operand_offset)
                .is_none(),
            "Shadowing Tier 1 operand_offset at $1002 must be cleared"
        );
        assert_eq!(
            state.annotations.get(loc_fc).and_then(|e| e.address_offset),
            Some(tier2_sym)
        );
        assert_eq!(
            state
                .disassembly
                .iter()
                .find(|l| l.address == Addr(0x1002))
                .expect("disassembly line at $1002 should exist")
                .operand,
            "zp_ptr + 1"
        );

        // Undo restores Tier 1 alt_base + 2 at $1002 and clears Tier 2 at $00FC
        state.undo_last_command();
        assert_eq!(
            state
                .annotations
                .get(loc_1002)
                .and_then(|e| e.operand_offset),
            Some(tier1_sym)
        );
        assert!(
            state
                .annotations
                .get(loc_fc)
                .and_then(|e| e.address_offset)
                .is_none()
        );
        assert_eq!(
            state
                .disassembly
                .iter()
                .find(|l| l.address == Addr(0x1002))
                .expect("disassembly line at $1002 should exist")
                .operand,
            "alt_base + 2"
        );

        // Redo re-applies Tier 2 zp_ptr + 1 and clears shadowing Tier 1
        state.redo_last_command();
        assert!(
            state
                .annotations
                .get(loc_1002)
                .and_then(|e| e.operand_offset)
                .is_none()
        );
        assert_eq!(
            state
                .disassembly
                .iter()
                .find(|l| l.address == Addr(0x1002))
                .expect("disassembly line at $1002 should exist")
                .operand,
            "zp_ptr + 1"
        );

        // Unrelated Tier 1 `operand_offset` on $1000 (`STA $FB` -> alt_base + 1) must NOT be
        // clobbered when setting a Tier 2 `address_offset` on a different target ($00FD) with
        // `site_addr = Some($1000)`!
        let unrelated_tier1 = SymbolicOffset {
            base: SymbolicOffsetBase::Location(loc_fa),
            offset: 1,
            radix: OffsetRadix::Decimal,
        };
        state.apply_operand_offsets(&[(Addr(0x1000), Some(unrelated_tier1))]);
        let fd_tier2 = SymbolicOffset {
            base: SymbolicOffsetBase::Location(loc_fb),
            offset: 2,
            radix: OffsetRadix::Decimal,
        };
        state.apply_address_offsets(&[(Addr(0x00FD), Some(fd_tier2))], Some(Addr(0x1000)));
        assert_eq!(
            state
                .annotations
                .get(loc_1000)
                .and_then(|e| e.operand_offset),
            Some(unrelated_tier1),
            "Unrelated Tier 1 operand_offset targeting $00FB must be preserved when setting Tier 2 on $00FD"
        );

        // Multi-update slice where the SECOND target ($00FB) matches $1000's Tier 1 offset still clears it
        let fe_tier2 = SymbolicOffset {
            base: SymbolicOffsetBase::Location(loc_fb),
            offset: 3,
            radix: OffsetRadix::Decimal,
        };
        let fb_tier2 = SymbolicOffset {
            base: SymbolicOffsetBase::Location(loc_fa),
            offset: 1,
            radix: OffsetRadix::Hex,
        };
        state.apply_address_offsets(
            &[
                (Addr(0x00FE), Some(fe_tier2)),
                (Addr(0x00FB), Some(fb_tier2)),
            ],
            Some(Addr(0x1000)),
        );
        assert!(
            state
                .annotations
                .get(loc_1000)
                .and_then(|e| e.operand_offset)
                .is_none(),
            "Multi-update batch must still clear Tier 1 on $1000 when a later target_addr ($00FB) matches"
        );
        let _ = loc_fd;
    }

    #[test]
    fn test_apply_immediate_format_clears_stale_operand_offset_and_preserves_matching() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        // $1000: LDA #$FF (A9 FF)
        state.raw_data = vec![0xA9, 0xFF];
        state.block_types = vec![BlockType::Code; 2];
        let loc_c100 = Location::external_base(Addr(0xC100));
        let loc_1000 = Location::Offset(0);
        state.labels.insert(
            loc_c100,
            vec![Label {
                name: "sub_C100".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::Subroutine,
            }],
        );
        state.perform_analysis();
        state.undo_stack = UndoStack::new();

        let sym = SymbolicOffset {
            base: SymbolicOffsetBase::Location(loc_c100),
            offset: -1,
            radix: OffsetRadix::Decimal,
        };
        state.apply_immediate_format_with_offset(
            Addr(0x1000),
            Some(ImmediateFormat::LowByte(Addr(0xC0FF))),
            Some(sym),
        );
        assert_eq!(state.disassembly[0].operand, "#<(sub_C100 - 1)");

        // Matching target ($C0FF) keeps operand_offset intact
        state.apply_immediate_format(Addr(0x1000), Some(ImmediateFormat::LowByte(Addr(0xC0FF))));
        assert_eq!(
            state
                .annotations
                .get(loc_1000)
                .and_then(|e| e.operand_offset),
            Some(sym)
        );

        // Switching to Hex clears stale operand_offset in the same undoable batch
        state.apply_immediate_format(Addr(0x1000), Some(ImmediateFormat::Hex));
        assert!(
            state
                .annotations
                .get(loc_1000)
                .and_then(|e| e.operand_offset)
                .is_none()
        );
        assert_eq!(state.disassembly[0].operand, "#$ff");

        // Single undo restores both LowByte($C0FF) and operand_offset
        state.undo_last_command();
        assert_eq!(
            state
                .annotations
                .get(loc_1000)
                .and_then(|e| e.operand_offset),
            Some(sym)
        );
        assert_eq!(state.disassembly[0].operand, "#<(sub_C100 - 1)");

        // Switching to LowByte of a DIFFERENT target ($D0FF) also clears stale operand_offset
        state.apply_immediate_format(Addr(0x1000), Some(ImmediateFormat::LowByte(Addr(0xD0FF))));
        assert!(
            state
                .annotations
                .get(loc_1000)
                .and_then(|e| e.operand_offset)
                .is_none()
        );
    }

    #[test]
    fn test_parse_symbolic_offset_input_valid_forms_and_radices() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        state.raw_data = vec![0xEA; 0x30];
        state.block_types = vec![BlockType::Code; 0x30];

        for (addr, name, ltype) in [
            (0x00FB, "zp_ptr", LabelType::UserDefined),
            (0x0400, "SCREEN_RAM", LabelType::UserDefined),
            (0xC100, "sub_C100", LabelType::Subroutine),
            (0x0100, "stack_tab", LabelType::UserDefined),
            (0x1000, "irq", LabelType::Subroutine),
            (0x00FD, "loop_var", LabelType::LocalUserDefined),
            (0x1010, "scoped_local", LabelType::LocalUserDefined),
        ] {
            let loc = state.addr_to_location_fallback(Addr(addr));
            state.labels.insert(
                loc,
                vec![Label {
                    name: name.to_string(),
                    kind: LabelKind::User,
                    label_type: ltype,
                }],
            );
        }
        state
            .annotations
            .update(Location::Offset(0), |e| e.scope = Some(0x20));

        let ext_base = |a: u16| SymbolicOffsetBase::Location(Location::external_base(Addr(a)));

        // 1. Decimal positive
        assert_eq!(
            state
                .parse_symbolic_offset_input(
                    "zp_ptr + 1",
                    Addr(0x00FC),
                    OffsetAddressing::ZeroPage,
                    None
                )
                .expect("valid zero-page symbolic offset should parse"),
            Some(SymbolicOffset {
                base: ext_base(0x00FB),
                offset: 1,
                radix: OffsetRadix::Decimal,
            })
        );

        // 2. Hex `$` negative
        assert_eq!(
            state
                .parse_symbolic_offset_input(
                    "sub_C100 - $10",
                    Addr(0xC0F0),
                    OffsetAddressing::Absolute,
                    None
                )
                .expect("valid absolute symbolic offset should parse"),
            Some(SymbolicOffset {
                base: ext_base(0xC100),
                offset: -16,
                radix: OffsetRadix::Hex,
            })
        );

        // 3. Hex `0x` positive
        assert_eq!(
            state
                .parse_symbolic_offset_input(
                    "SCREEN_RAM + 0x28",
                    Addr(0x0428),
                    OffsetAddressing::Absolute,
                    None
                )
                .expect("valid absolute symbolic offset should parse"),
            Some(SymbolicOffset {
                base: ext_base(0x0400),
                offset: 40,
                radix: OffsetRadix::Hex,
            })
        );

        // 4. Bare symbol auto-displacement & zero-offset clear
        assert_eq!(
            state
                .parse_symbolic_offset_input(
                    "SCREEN_RAM",
                    Addr(0x0428),
                    OffsetAddressing::Absolute,
                    None
                )
                .expect("valid absolute symbolic offset should parse"),
            Some(SymbolicOffset {
                base: ext_base(0x0400),
                offset: 40,
                radix: OffsetRadix::Decimal,
            })
        );
        assert_eq!(
            state
                .parse_symbolic_offset_input(
                    "sub_C100",
                    Addr(0xC0FF),
                    OffsetAddressing::Absolute,
                    None
                )
                .expect("valid absolute symbolic offset should parse"),
            Some(SymbolicOffset {
                base: ext_base(0xC100),
                offset: -1,
                radix: OffsetRadix::Decimal,
            })
        );
        assert_eq!(
            state
                .parse_symbolic_offset_input(
                    "zp_ptr",
                    Addr(0x00FB),
                    OffsetAddressing::ZeroPage,
                    None
                )
                .expect("valid zero-page symbolic offset should parse"),
            None
        );

        // 5. Hex/numeric base & outer parentheses
        assert_eq!(
            state
                .parse_symbolic_offset_input(
                    "$C100 - 1",
                    Addr(0xC0FF),
                    OffsetAddressing::Absolute,
                    None
                )
                .expect("valid absolute symbolic offset should parse"),
            Some(SymbolicOffset {
                base: ext_base(0xC100),
                offset: -1,
                radix: OffsetRadix::Decimal,
            })
        );
        assert_eq!(
            state
                .parse_symbolic_offset_input(
                    "  (0xC100 - 1)  ",
                    Addr(0xC0FF),
                    OffsetAddressing::Absolute,
                    None
                )
                .expect("valid absolute symbolic offset should parse"),
            Some(SymbolicOffset {
                base: ext_base(0xC100),
                offset: -1,
                radix: OffsetRadix::Decimal,
            })
        );
        assert_eq!(
            state
                .parse_symbolic_offset_input(
                    "$0400",
                    Addr(0x0428),
                    OffsetAddressing::Absolute,
                    None
                )
                .expect("valid absolute symbolic offset should parse"),
            Some(SymbolicOffset {
                base: ext_base(0x0400),
                offset: 40,
                radix: OffsetRadix::Decimal,
            })
        );

        // 6. Signed displacement shorthand
        assert_eq!(
            state
                .parse_symbolic_offset_input("+1", Addr(0x00FC), OffsetAddressing::ZeroPage, None)
                .expect("valid zero-page symbolic offset should parse"),
            Some(SymbolicOffset {
                base: ext_base(0x00FB),
                offset: 1,
                radix: OffsetRadix::Decimal,
            })
        );
        assert_eq!(
            state
                .parse_symbolic_offset_input(
                    "- $10",
                    Addr(0xC0F0),
                    OffsetAddressing::Absolute,
                    None
                )
                .expect("valid absolute symbolic offset should parse"),
            Some(SymbolicOffset {
                base: ext_base(0xC100),
                offset: -16,
                radix: OffsetRadix::Hex,
            })
        );

        // 7. Scoped & local labels (`_`, `.`, `@` inside scope, and `irq.` / `irq::` outside)
        let irq_scope = Some(AddrSpan {
            start: Addr(0x1000),
            end: Addr(0x1020),
        });
        assert_eq!(state.enclosing_scope_for_address(Addr(0x1010)), irq_scope);
        for local_expr in ["_loop_var + 1", ".loop_var + 1", "@loop_var + 1"] {
            assert_eq!(
                state
                    .parse_symbolic_offset_input(
                        local_expr,
                        Addr(0x00FE),
                        OffsetAddressing::ZeroPage,
                        irq_scope
                    )
                    .expect("scoped zero-page symbolic offset should parse"),
                Some(SymbolicOffset {
                    base: ext_base(0x00FD),
                    offset: 1,
                    radix: OffsetRadix::Decimal,
                }),
                "failed on {local_expr}"
            );
        }
        for scoped_expr in ["irq.scoped_local + 1", "irq::scoped_local + 1"] {
            assert_eq!(
                state
                    .parse_symbolic_offset_input(
                        scoped_expr,
                        Addr(0x1011),
                        OffsetAddressing::Absolute,
                        None
                    )
                    .expect("valid absolute symbolic offset should parse"),
                Some(SymbolicOffset {
                    base: SymbolicOffsetBase::Location(Location::Offset(0x10)),
                    offset: 1,
                    radix: OffsetRadix::Decimal,
                }),
                "failed on {scoped_expr}"
            );
        }
        // Unscoped local outside `irq` must not leak into explicit `irq.loop_var` lookups.
        assert!(
            state
                .parse_symbolic_offset_input(
                    "irq.loop_var + 1",
                    Addr(0x00FE),
                    OffsetAddressing::ZeroPage,
                    None
                )
                .is_err()
        );

        // 8. Clear tokens
        for clear_tok in ["", "   ", "0", "+0", "-0", "$0", "0x0"] {
            assert_eq!(
                state
                    .parse_symbolic_offset_input(
                        clear_tok,
                        Addr(0x00FC),
                        OffsetAddressing::ZeroPage,
                        None
                    )
                    .expect("clear token should return Ok(None)"),
                None,
                "clear token '{clear_tok}' should return Ok(None)"
            );
        }
    }

    #[test]
    fn test_parse_symbolic_offset_input_errors_bounds_and_zp_mode_enforcement() {
        let mut state = AppState::new();
        for (addr, name) in [(0x00FB, "zp_ptr"), (0x0100, "stack_tab")] {
            state.labels.insert(
                Location::external_base(Addr(addr)),
                vec![Label {
                    name: name.to_string(),
                    kind: LabelKind::User,
                    label_type: LabelType::UserDefined,
                }],
            );
        }

        // 1. Target mismatch with actionable suggestion
        let mismatch_err = state
            .parse_symbolic_offset_input(
                "zp_ptr + 2",
                Addr(0x00FC),
                OffsetAddressing::ZeroPage,
                None,
            )
            .expect_err("invalid symbolic offset should be rejected");
        assert!(mismatch_err.contains("$00FD"), "got: {mismatch_err}");
        assert!(mismatch_err.contains("$00FC"), "got: {mismatch_err}");
        assert!(mismatch_err.contains("zp_ptr + 1"), "got: {mismatch_err}");

        // 2. Unknown base symbol
        assert!(
            state
                .parse_symbolic_offset_input(
                    "missing_sym + 1",
                    Addr(0x00FC),
                    OffsetAddressing::Absolute,
                    None
                )
                .is_err()
        );

        // 3. Non-wrapping 16-bit bounds (`base = effective_addr - offset`)
        assert!(
            state
                .parse_symbolic_offset_input(
                    "$0000 - 1",
                    Addr(0xFFFF),
                    OffsetAddressing::Absolute,
                    None
                )
                .is_err()
        );
        assert!(
            state
                .parse_symbolic_offset_input(
                    "$FFFF + 1",
                    Addr(0x0000),
                    OffsetAddressing::Absolute,
                    None
                )
                .is_err()
        );
        assert!(
            state
                .parse_symbolic_offset_input("+1", Addr(0x0000), OffsetAddressing::Absolute, None)
                .is_err(),
            "+1 at $0000 implies base = -1 (underflow)"
        );
        assert!(
            state
                .parse_symbolic_offset_input("-1", Addr(0xFFFF), OffsetAddressing::Absolute, None)
                .is_err(),
            "-1 at $FFFF implies base = $10000 (overflow)"
        );
        // Exact boundary hits remain valid
        assert_eq!(
            state
                .parse_symbolic_offset_input("-1", Addr(0x0000), OffsetAddressing::Absolute, None)
                .expect("valid absolute symbolic offset should parse"),
            Some(SymbolicOffset {
                base: SymbolicOffsetBase::Location(Location::external_base(Addr(0x0001))),
                offset: -1,
                radix: OffsetRadix::Decimal,
            })
        );
        assert_eq!(
            state
                .parse_symbolic_offset_input("+1", Addr(0xFFFF), OffsetAddressing::Absolute, None)
                .expect("valid absolute symbolic offset should parse"),
            Some(SymbolicOffset {
                base: SymbolicOffsetBase::Location(Location::external_base(Addr(0xFFFE))),
                offset: 1,
                radix: OffsetRadix::Decimal,
            })
        );

        // 4. `i16` overflow (`diff = +65535`)
        assert!(
            state
                .parse_symbolic_offset_input(
                    "$0000",
                    Addr(0xFFFF),
                    OffsetAddressing::Absolute,
                    None
                )
                .is_err()
        );

        // 5. ZP vs Forced-Absolute Rule (`stack_tab` = $0100 at effective $00FF)
        let zp_err = state
            .parse_symbolic_offset_input(
                "stack_tab - 1",
                Addr(0x00FF),
                OffsetAddressing::ZeroPage,
                None,
            )
            .expect_err("invalid symbolic offset should be rejected");
        assert!(zp_err.contains("<= $00FF"), "got: {zp_err}");

        assert_eq!(
            state
                .parse_symbolic_offset_input(
                    "stack_tab - 1",
                    Addr(0x00FF),
                    OffsetAddressing::Absolute,
                    None
                )
                .expect("valid absolute symbolic offset should parse"),
            Some(SymbolicOffset {
                base: SymbolicOffsetBase::Location(Location::external_base(Addr(0x0100))),
                offset: -1,
                radix: OffsetRadix::Decimal,
            })
        );

        // 6. Multi-byte UTF-8 inputs must return Err cleanly without char-boundary slicing panics
        for utf8_input in ["ä + 1", "ä", "ä.member + 1", "🚀 - 1", "🚀.x"] {
            assert!(
                state
                    .parse_symbolic_offset_input(
                        utf8_input,
                        Addr(0x00FC),
                        OffsetAddressing::Absolute,
                        None
                    )
                    .is_err(),
                "Multi-byte UTF-8 input '{utf8_input}' must return Err cleanly"
            );
        }
        assert!(
            state
                .apply_user_label_or_address_offset(
                    Addr(0x00FC),
                    "ä + 1",
                    LabelLocality::Global,
                    None,
                )
                .is_err()
        );

        // 7. Cross-scope `LocalUserDefined` isolation (`irq_a` at $1000..=$1020 vs `irq_b` at $2000..=$2020)
        state.set_origin(Addr(0x1000));
        state.raw_data = vec![0xEA; 0x1030];
        state.block_types = vec![BlockType::Code; 0x1030];
        for (addr, name, ltype) in [
            (0x1000, "irq_a", LabelType::Subroutine),
            (0x1010, "inner_local", LabelType::LocalUserDefined),
            (0x2000, "irq_b", LabelType::Subroutine),
        ] {
            let loc = state.addr_to_location_fallback(Addr(addr));
            state.labels.insert(
                loc,
                vec![Label {
                    name: name.to_string(),
                    kind: LabelKind::User,
                    label_type: ltype,
                }],
            );
        }
        state
            .annotations
            .update(Location::Offset(0x0000), |e| e.scope = Some(0x0020));
        state
            .annotations
            .update(Location::Offset(0x1000), |e| e.scope = Some(0x1020));

        // Valid inside owning scope `irq_a` and via `irq_a.inner_local`
        assert_eq!(
            state
                .parse_symbolic_offset_input(
                    "_inner_local + 1",
                    Addr(0x1011),
                    OffsetAddressing::Absolute,
                    Some(AddrSpan {
                        start: Addr(0x1000),
                        end: Addr(0x1020),
                    }),
                )
                .expect("scoped symbolic offset should parse"),
            Some(SymbolicOffset {
                base: SymbolicOffsetBase::Location(Location::Offset(0x0010)),
                offset: 1,
                radix: OffsetRadix::Decimal,
            })
        );
        assert_eq!(
            state
                .parse_symbolic_offset_input(
                    "irq_a.inner_local + 1",
                    Addr(0x1011),
                    OffsetAddressing::Absolute,
                    None
                )
                .expect("valid absolute symbolic offset should parse"),
            Some(SymbolicOffset {
                base: SymbolicOffsetBase::Location(Location::Offset(0x0010)),
                offset: 1,
                radix: OffsetRadix::Decimal,
            })
        );

        // Must NOT leak into sibling scope `irq_b` or unscoped global lookup
        assert!(
            state
                .parse_symbolic_offset_input(
                    "irq_b.inner_local + 1",
                    Addr(0x1011),
                    OffsetAddressing::Absolute,
                    None
                )
                .is_err(),
            "irq_a's inner_local must not leak through irq_b.inner_local"
        );
        assert!(
            state
                .parse_symbolic_offset_input(
                    "_inner_local + 1",
                    Addr(0x1011),
                    OffsetAddressing::Absolute,
                    Some(AddrSpan {
                        start: Addr(0x2000),
                        end: Addr(0x2020),
                    }),
                )
                .is_err(),
            "irq_a's inner_local must not leak when current_scope is irq_b"
        );
        assert!(
            state
                .parse_symbolic_offset_input(
                    "_inner_local + 1",
                    Addr(0x1011),
                    OffsetAddressing::Absolute,
                    None
                )
                .is_err(),
            "Scoped inner_local must not leak into unscoped lookup"
        );
    }

    #[test]
    fn test_effective_target_at_address_and_in_range_code_modes_and_relative_exclusion() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        // $1000: A5 FB       LDA $FB          (ZeroPage -> is_zp = true)
        // $1002: B1 FB       LDA ($FB),Y      (IndirectY -> is_zp = true)
        // $1004: BD FF 1F    LDA $1FFF,X      (AbsoluteX -> is_zp = false)
        // $1007: 6C 00 C0    JMP ($C000)      (Indirect -> is_zp = false)
        // $100A: A9 42       LDA #$42         (plain Immediate -> excluded)
        // $100C: A9 FF       LDA #$FF         (LowByte($C0FF) -> is_zp = false)
        // $100E: CA          DEX              (Implied -> excluded)
        // $100F: 0A          ASL A            (Accumulator -> excluded)
        // $1010: D0 EE       BNE $1000        (Relative -> excluded per Landmine 9!)
        state.raw_data = vec![
            0xA5, 0xFB, // $1000
            0xB1, 0xFB, // $1002
            0xBD, 0xFF, 0x1F, // $1004
            0x6C, 0x00, 0xC0, // $1007
            0xA9, 0x42, // $100A
            0xA9, 0xFF, // $100C
            0xCA, // $100E
            0x0A, // $100F
            0xD0, 0xEE, // $1010
        ];
        state.block_types = vec![BlockType::Code; state.raw_data.len()];
        state.annotations.update(Location::Offset(0x000C), |e| {
            e.immediate_format = Some(ImmediateFormat::LowByte(Addr(0xC0FF)));
        });

        assert_eq!(
            state.effective_target_at_address(Addr(0x1000)),
            Some(EffectiveTarget {
                site_addr: Addr(0x1000),
                raw_target: Addr(0x00FB),
                addressing: OffsetAddressing::ZeroPage,
            })
        );
        assert_eq!(
            state.effective_target_at_address(Addr(0x1002)),
            Some(EffectiveTarget {
                site_addr: Addr(0x1002),
                raw_target: Addr(0x00FB),
                addressing: OffsetAddressing::ZeroPage,
            })
        );
        assert_eq!(
            state.effective_target_at_address(Addr(0x1004)),
            Some(EffectiveTarget {
                site_addr: Addr(0x1004),
                raw_target: Addr(0x1FFF),
                addressing: OffsetAddressing::Absolute,
            })
        );
        assert_eq!(
            state.effective_target_at_address(Addr(0x1007)),
            Some(EffectiveTarget {
                site_addr: Addr(0x1007),
                raw_target: Addr(0xC000),
                addressing: OffsetAddressing::Absolute,
            })
        );
        assert_eq!(state.effective_target_at_address(Addr(0x100A)), None);
        assert_eq!(
            state.effective_target_at_address(Addr(0x100C)),
            Some(EffectiveTarget {
                site_addr: Addr(0x100C),
                raw_target: Addr(0xC0FF),
                addressing: OffsetAddressing::Absolute,
            })
        );
        assert_eq!(state.effective_target_at_address(Addr(0x100E)), None);
        assert_eq!(state.effective_target_at_address(Addr(0x100F)), None);
        assert_eq!(state.effective_target_at_address(Addr(0x1010)), None);

        // Mid-instruction operand byte ($1005 inside LDA $1FFF,X) must NOT misdecode as an opcode
        assert_eq!(state.effective_target_at_address(Addr(0x1005)), None);

        let all = state.effective_targets_in_range(Addr(0x1000), Addr(0x1011));
        assert_eq!(
            all,
            vec![
                EffectiveTarget {
                    site_addr: Addr(0x1000),
                    raw_target: Addr(0x00FB),
                    addressing: OffsetAddressing::ZeroPage,
                },
                EffectiveTarget {
                    site_addr: Addr(0x1002),
                    raw_target: Addr(0x00FB),
                    addressing: OffsetAddressing::ZeroPage,
                },
                EffectiveTarget {
                    site_addr: Addr(0x1004),
                    raw_target: Addr(0x1FFF),
                    addressing: OffsetAddressing::Absolute,
                },
                EffectiveTarget {
                    site_addr: Addr(0x1007),
                    raw_target: Addr(0xC000),
                    addressing: OffsetAddressing::Absolute,
                },
                EffectiveTarget {
                    site_addr: Addr(0x100C),
                    raw_target: Addr(0xC0FF),
                    addressing: OffsetAddressing::Absolute,
                },
            ]
        );
    }

    #[test]
    fn test_effective_targets_in_range_address_and_split_tables_backward_scan_and_dedup() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x2000));
        // 1. $2000..=$2005: BlockType::Address (3 words: $C0FF, $C1FF, $C2FF)
        // 2. $2006..=$2009: LoHiAddress Sub-block 1 (2 pairs: $D0FF, $D1FF)
        // 3. $200A..=$200F: LoHiAddress Sub-block 2 (splitter at $200A, 3 pairs: $E0FF, $E1FF, $E2FF)
        // 4. $2010..=$2013: HiLoAddress (2 pairs: $F0FF, $F1FF)
        state.raw_data = vec![
            0xFF, 0xC0, 0xFF, 0xC1, 0xFF, 0xC2, // $2000..=$2005 Address
            0xFF, 0xFF, 0xD0, 0xD1, // $2006..=$2009 LoHi Sub-block 1
            0xFF, 0xFF, 0xFF, 0xE0, 0xE1, 0xE2, // $200A..=$200F LoHi Sub-block 2
            0xF0, 0xF1, 0xFF, 0xFF, // $2010..=$2013 HiLo
        ];
        let mut block_types = vec![BlockType::Address; 6];
        block_types.extend(vec![BlockType::LoHiAddress; 10]);
        block_types.extend(vec![BlockType::HiLoAddress; 4]);
        state.block_types = block_types;
        state.splitters.insert(Location::Offset(0x0A));

        // Add a midpoint label `table_hi` on the high-byte half ($200D) of Sub-block 2 to verify
        // standard 6502 `LDA table_hi,X` labels do not split `LoHiAddress` pairing.
        state.labels.insert(
            Location::Offset(0x0D),
            vec![Label {
                name: "table_hi".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::Field,
            }],
        );

        // 1. Interior word of multi-word BlockType::Address
        assert_eq!(
            state.effective_targets_in_range(Addr(0x2002), Addr(0x2002)),
            vec![EffectiveTarget {
                site_addr: Addr(0x2002),
                raw_target: Addr(0xC1FF),
                addressing: OffsetAddressing::Absolute,
            }]
        );

        // 2. Second-half backward scan on LoHiAddress Sub-block 2 (stopping at splitter $200A!)
        assert_eq!(
            state.effective_targets_in_range(Addr(0x200D), Addr(0x200F)),
            vec![
                EffectiveTarget {
                    site_addr: Addr(0x200A),
                    raw_target: Addr(0xE0FF),
                    addressing: OffsetAddressing::Absolute,
                },
                EffectiveTarget {
                    site_addr: Addr(0x200B),
                    raw_target: Addr(0xE1FF),
                    addressing: OffsetAddressing::Absolute,
                },
                EffectiveTarget {
                    site_addr: Addr(0x200C),
                    raw_target: Addr(0xE2FF),
                    addressing: OffsetAddressing::Absolute,
                },
            ]
        );
        assert_eq!(
            state.effective_target_at_address(Addr(0x200E)),
            Some(EffectiveTarget {
                site_addr: Addr(0x200B),
                raw_target: Addr(0xE1FF),
                addressing: OffsetAddressing::Absolute,
            })
        );

        // 3. Full-table deduplication across both halves ($200A..=$200F yields 3 pairs, NOT 6!)
        assert_eq!(
            state.effective_targets_in_range(Addr(0x200A), Addr(0x200F)),
            vec![
                EffectiveTarget {
                    site_addr: Addr(0x200A),
                    raw_target: Addr(0xE0FF),
                    addressing: OffsetAddressing::Absolute,
                },
                EffectiveTarget {
                    site_addr: Addr(0x200B),
                    raw_target: Addr(0xE1FF),
                    addressing: OffsetAddressing::Absolute,
                },
                EffectiveTarget {
                    site_addr: Addr(0x200C),
                    raw_target: Addr(0xE2FF),
                    addressing: OffsetAddressing::Absolute,
                },
            ]
        );

        // 4. HiLoAddress second-half backward scan ($2012..=$2013 -> canonical $2010..=$2011)
        assert_eq!(
            state.effective_targets_in_range(Addr(0x2012), Addr(0x2013)),
            vec![
                EffectiveTarget {
                    site_addr: Addr(0x2010),
                    raw_target: Addr(0xF0FF),
                    addressing: OffsetAddressing::Absolute,
                },
                EffectiveTarget {
                    site_addr: Addr(0x2011),
                    raw_target: Addr(0xF1FF),
                    addressing: OffsetAddressing::Absolute,
                },
            ]
        );
    }

    #[test]
    fn test_suggest_symbolic_offset_across_idioms_and_existing_tiers() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        // $1000: STA $FC (85 FC)
        // $1002: LDA $0428,X (BD 28 04)
        // $1005: LoHiAddress 1 pair ($C0FF -> FF C0)
        state.raw_data = vec![0x85, 0xFC, 0xBD, 0x28, 0x04, 0xFF, 0xC0];
        state.block_types = vec![
            BlockType::Code,
            BlockType::Code,
            BlockType::Code,
            BlockType::Code,
            BlockType::Code,
            BlockType::LoHiAddress,
            BlockType::LoHiAddress,
        ];
        state.insert_user_labels(&[
            (0x00FB, "zp_ptr"),
            (0x0400, "SCREEN_RAM"),
            (0xC100, "sub_C100"),
        ]);

        // 1. ZP pointer high byte on Code instruction -> global true
        assert_eq!(
            state.suggest_symbolic_offset(
                Some(Addr(0x1000)),
                Addr(0x00FC),
                OffsetAddressing::ZeroPage,
            ),
            SymbolicOffsetSuggestion {
                expression: "zp_ptr + 1".to_string(),
                default_is_global: true,
            }
        );

        // 2. Screen stride on Code instruction -> global true
        assert_eq!(
            state.suggest_symbolic_offset(
                Some(Addr(0x1002)),
                Addr(0x0428),
                OffsetAddressing::Absolute,
            ),
            SymbolicOffsetSuggestion {
                expression: "SCREEN_RAM + 40".to_string(),
                default_is_global: true,
            }
        );

        // 3. RTS dispatch entry on LoHiAddress table -> global false
        assert_eq!(
            state.suggest_symbolic_offset(
                Some(Addr(0x1005)),
                Addr(0xC0FF),
                OffsetAddressing::Absolute,
            ),
            SymbolicOffsetSuggestion {
                expression: "sub_C100 - 1".to_string(),
                default_is_global: false,
            }
        );

        // 4. Existing Tier 1 overrides heuristic with global = false
        state.annotations.update(Location::Offset(2), |e| {
            e.operand_offset = Some(SymbolicOffset {
                base: SymbolicOffsetBase::Location(Location::external_base(Addr(0x0400))),
                offset: 40,
                radix: OffsetRadix::Hex,
            });
        });
        assert_eq!(
            state.suggest_symbolic_offset(
                Some(Addr(0x1002)),
                Addr(0x0428),
                OffsetAddressing::Absolute,
            ),
            SymbolicOffsetSuggestion {
                expression: "SCREEN_RAM + $28".to_string(),
                default_is_global: false,
            }
        );
    }

    #[test]
    fn test_plain_user_label_validation_rejects_corrupt_syntax_and_normalizes_local_prefixes() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        state.raw_data = vec![0xEA; 0x30];
        state.block_types = vec![BlockType::Code; 0x30];
        state.insert_typed_user_labels(&[
            (0x00FB, "zp_ptr", LabelType::UserDefined),
            (0x1000, "irq_scope", LabelType::Subroutine),
            (0x1010, "local_base", LabelType::LocalUserDefined),
        ]);
        state
            .annotations
            .update(Location::Offset(0), |e| e.scope = Some(0x20));

        // 1. Corrupt plain global labels (`LabelLocality::Global`) rejected by both validator & mutator
        for bad_global in [
            "(foo)",
            "foo:bar",
            "a..b",
            "123",
            "foo!bar",
            "my label",
            "$0400",
            ".dot_global",
            "@at_global",
            "0abc",
        ] {
            assert!(
                state
                    .create_set_user_label_command(Addr(0x1004), bad_global, LabelLocality::Global)
                    .is_err(),
                "create_set_user_label_command should reject '{bad_global}'"
            );
            assert!(
                state
                    .validate_user_label_or_address_offset(
                        Addr(0x1004),
                        bad_global,
                        LabelLocality::Global,
                        None,
                    )
                    .is_err(),
                "validate_user_label_or_address_offset should reject '{bad_global}'"
            );
            assert!(
                state
                    .apply_user_label_or_address_offset(
                        Addr(0x1004),
                        bad_global,
                        LabelLocality::Global,
                        None,
                    )
                    .is_err(),
                "apply_user_label_or_address_offset should reject '{bad_global}'"
            );
            assert!(
                !state.labels.contains_key(&Location::Offset(4)),
                "Failed label '{bad_global}' must not mutate state.labels"
            );
        }

        // 2. Corrupt local labels (`LabelLocality::Local`) rejected even after single prefix strip
        for bad_local in [
            "(foo)", "foo:bar", "a..b", "123", "_1", ".1", "@1", "..loop", "@@loop", ".", "@", "_",
        ] {
            assert!(
                state
                    .create_set_user_label_command(Addr(0x1004), bad_local, LabelLocality::Local)
                    .is_err(),
                "Local label validation should reject '{bad_local}'"
            );
            assert!(
                state
                    .validate_user_label_or_address_offset(
                        Addr(0x1004),
                        bad_local,
                        LabelLocality::Local,
                        None,
                    )
                    .is_err(),
                "validate_user_label_or_address_offset(local) should reject '{bad_local}'"
            );
        }

        // 3. Duplicate label rejected by `validate_user_label_or_address_offset` without mutating
        assert!(
            state
                .validate_user_label_or_address_offset(
                    Addr(0x1004),
                    "zp_ptr",
                    LabelLocality::Global,
                    None,
                )
                .is_err()
        );

        // 4. Valid local labels normalize optional single `_`, `.`, or `@` prefix to canonical name
        for raw_local in ["loop_1", "_loop_1", ".loop_1", "@loop_1"] {
            state
                .validate_user_label_or_address_offset(
                    Addr(0x1004),
                    raw_local,
                    LabelLocality::Local,
                    None,
                )
                .expect("valid local label should pass validation");
            state
                .apply_user_label_or_address_offset(
                    Addr(0x1004),
                    raw_local,
                    LabelLocality::Local,
                    None,
                )
                .expect("valid local label should apply");
            let applied = &state
                .labels
                .get(&Location::Offset(4))
                .expect("local label should exist at $1004")[0];
            assert_eq!(applied.name, "loop_1");
            assert_eq!(applied.label_type, LabelType::LocalUserDefined);
        }

        // 5. Clearing via `""` or whitespace `"   "` validates and clears cleanly
        state
            .validate_user_label_or_address_offset(Addr(0x1004), "", LabelLocality::Global, None)
            .expect("empty input should validate as clear operation");
        state
            .apply_user_label_or_address_offset(Addr(0x1004), "   ", LabelLocality::Global, None)
            .expect("whitespace input should clear label");
        assert!(!state.labels.contains_key(&Location::Offset(4)));

        // 6. `validate_user_label_or_address_offset` honors `site_addr` scope for offset expressions
        assert!(
            state
                .validate_user_label_or_address_offset(
                    Addr(0x1011),
                    "_local_base + 1",
                    LabelLocality::Global,
                    Some(Addr(0x1005)),
                )
                .is_ok()
        );
        assert!(
            state
                .validate_user_label_or_address_offset(
                    Addr(0x1025),
                    "_local_base + $15",
                    LabelLocality::Global,
                    None,
                )
                .is_err(),
            "Scoped _local_base must not validate outside scope when site_addr is None"
        );
    }

    #[test]
    fn test_is_symbolic_clear_input_balanced_and_unbalanced_parentheses() {
        for clear_tok in [
            "",
            "   ",
            "()",
            "( ( ) )",
            "0",
            "(0)",
            "( (0) )",
            "+0",
            "-0",
            "$0",
            "0x0",
            "0X0",
            "( + $0 )",
            "( - 0x0 )",
        ] {
            assert!(
                AppState::is_symbolic_clear_input(clear_tok),
                "Expected '{clear_tok}' to be recognized as symbolic clear input"
            );
        }

        let state = AppState::new();
        for non_clear in ["(0", "0)", "((0)", "(0) + (0)", "$0000", "zp_ptr"] {
            assert!(
                !AppState::is_symbolic_clear_input(non_clear),
                "'{non_clear}' must NOT be treated as a clear input"
            );
        }
        for unbalanced in ["(0", "0)", "((0)", "(0) + (0)"] {
            assert!(
                state
                    .parse_symbolic_offset_input(
                        unbalanced,
                        Addr(0x00FC),
                        OffsetAddressing::Absolute,
                        None
                    )
                    .is_err(),
                "Unbalanced input '{unbalanced}' must return Err"
            );
        }
    }

    #[test]
    fn test_performance_64k_symbolic_offset_range_scopes_and_split_tables() {
        let state = AppState::build_64k_symbolic_offset_fixture();

        // Verify `O(log S)` `enclosing_scope_for_address` boundary exactness
        assert_eq!(state.enclosing_scope_for_address(Addr(0x0FFF)), None);
        assert_eq!(
            state.enclosing_scope_for_address(Addr(0x1000)),
            Some(AddrSpan {
                start: Addr(0x1000),
                end: Addr(0x1020),
            })
        );
        assert_eq!(
            state.enclosing_scope_for_address(Addr(0x1020)),
            Some(AddrSpan {
                start: Addr(0x1000),
                end: Addr(0x1020),
            })
        );
        assert_eq!(state.enclosing_scope_for_address(Addr(0x1021)), None);

        let split_targets = state.effective_targets_with_pair_in_range(Addr(0x4000), Addr(0x41FF));
        assert_eq!(split_targets.len(), 256);
        assert_eq!(
            split_targets[0],
            OperandTargetSite {
                site_location: Location::Offset(0x4000),
                site_addr: Addr(0x4000),
                raw_target: Addr(0x7FFF),
                is_zero_page_mode: false,
                second_pair_location: Some(Location::Offset(0x4100)),
                second_pair_addr: Some(Addr(0x4100)),
            }
        );
        assert_eq!(
            split_targets[255],
            OperandTargetSite {
                site_location: Location::Offset(0x40FF),
                site_addr: Addr(0x40FF),
                raw_target: Addr(0x8FEF),
                is_zero_page_mode: false,
                second_pair_location: Some(Location::Offset(0x41FF)),
                second_pair_addr: Some(Addr(0x41FF)),
            }
        );

        let mut cache = SymbolicBaseCache::default();
        let zero_scope = state.enclosing_scope_for_address(Addr(0x6000));
        assert_eq!(
            state
                .parse_symbolic_offset_input_cached(
                    "big_struct",
                    Addr(0x6000),
                    OffsetAddressing::Absolute,
                    zero_scope,
                    &mut cache,
                )
                .expect("cached symbolic offset lookup should succeed"),
            None
        );

        let mut resolved_fields = 0usize;
        for addr_u16 in 0x6001u16..=0x61FFu16 {
            let addr = Addr(addr_u16);
            let scope = state.enclosing_scope_for_address(addr);
            let parsed = state
                .parse_symbolic_offset_input_cached(
                    "big_struct",
                    addr,
                    OffsetAddressing::Absolute,
                    scope,
                    &mut cache,
                )
                .expect("cached symbolic offset lookup should succeed");
            assert_eq!(
                parsed,
                Some(SymbolicOffset {
                    base: SymbolicOffsetBase::Location(Location::Offset(0x6000)),
                    offset: (addr_u16 - 0x6000) as i16,
                    radix: OffsetRadix::Decimal,
                })
            );
            resolved_fields += 1;
        }
        assert_eq!(resolved_fields, 511);
    }

    #[test]
    fn test_system_labels_suggest_resolve_and_restore_on_offset_clear() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        state.settings.all_labels = true;
        state
            .settings
            .enabled_features
            .insert("Lower Page".to_string(), true);
        // $1000: STA $0428 (8D 28 04), $1003: JSR $FF84 (20 84 FF), $1006: RTS (60)
        state.raw_data = vec![0x8D, 0x28, 0x04, 0x20, 0x84, 0xFF, 0x60];
        state.block_types = vec![BlockType::Code; state.raw_data.len()];
        state.load_system_assets();
        let _ = state.perform_analysis();

        let loc_0400 = Location::external_base(Addr(0x0400));
        let loc_ff81 = Location::external_base(Addr(0xFF81));
        let loc_ff84 = Location::external_base(Addr(0xFF84));
        let loc_ffd2 = Location::external_base(Addr(0xFFD2));

        // Unreferenced `$0400` (`SCREEN_MEM`) and `$FF81` (`KERNAL_CINT`) stay out of `state.labels`.
        assert!(!state.labels.contains_key(&loc_0400));
        assert!(!state.labels.contains_key(&loc_ff81));
        assert_eq!(
            state
                .labels
                .get(&loc_ff84)
                .and_then(|v| v.first())
                .map(|l| l.name.as_str()),
            Some("KERNAL_IOINIT")
        );

        // Unreferenced platform base (`KERNAL_CHROUT` at `$FFD2`) formats as `"KERNAL_CHROUT + 1"`
        // even when `$FFD3` has zero code XRefs so `$FFD2` remains only in `system_labels`.
        let unref_sym = state
            .apply_user_label_or_address_offset(
                Addr(0xFFD3),
                "KERNAL_CHROUT + 1",
                LabelLocality::Global,
                None,
            )
            .expect("label/offset validation should succeed")
            .expect("non-empty clearing action should return command");
        assert!(!state.labels.contains_key(&loc_ffd2));
        assert_eq!(
            state.format_symbolic_offset(unref_sym, None, OffsetAddressing::Absolute),
            "KERNAL_CHROUT + 1"
        );
        assert_eq!(
            state.suggest_symbolic_offset(None, Addr(0xFFD3), OffsetAddressing::Absolute),
            SymbolicOffsetSuggestion {
                expression: "KERNAL_CHROUT + 1".to_string(),
                default_is_global: true,
            }
        );
        state.apply_address_offsets(&[(Addr(0xFFD3), None)], None);

        // Suggest `SCREEN_MEM + 40` from `state.system_labels` on `STA $0428`.
        assert_eq!(
            state.suggest_symbolic_offset(
                Some(Addr(0x1000)),
                Addr(0x0428),
                OffsetAddressing::Absolute,
            ),
            SymbolicOffsetSuggestion {
                expression: "SCREEN_MEM + 40".to_string(),
                default_is_global: true,
            }
        );

        // Suggestion and base resolution skip excluded addresses.
        state.excluded_addresses.insert(Addr(0x0400));
        assert_eq!(
            state.suggest_symbolic_offset(
                Some(Addr(0x1000)),
                Addr(0x0428),
                OffsetAddressing::Absolute,
            ),
            SymbolicOffsetSuggestion {
                expression: "SYS_TAPEBUF + 236".to_string(),
                default_is_global: true,
            }
        );
        assert!(
            state
                .parse_symbolic_offset_input(
                    "SCREEN_MEM + 40",
                    Addr(0x0428),
                    OffsetAddressing::Absolute,
                    None
                )
                .is_err()
        );
        state.excluded_addresses.remove(&Addr(0x0400));

        // Parse and apply `"SCREEN_MEM + 40"`, emitting `SCREEN_MEM = $0400` and `sta SCREEN_MEM + 40`.
        let parsed = state
            .parse_symbolic_offset_input(
                "SCREEN_MEM + 40",
                Addr(0x0428),
                OffsetAddressing::Absolute,
                None,
            )
            .expect("valid absolute symbolic offset should parse");
        state.apply_address_offsets(&[(Addr(0x0428), parsed)], Some(Addr(0x1000)));
        assert!(state.disassembly.iter().any(|l| {
            l.external_label_address == Some(Addr(0x0400)) && l.mnemonic.contains("SCREEN_MEM")
        }));
        let sta_line = state
            .disassembly
            .iter()
            .find(|l| l.address == Addr(0x1000) && !l.bytes.is_empty())
            .expect("disassembly line at $1000 should exist");
        assert_eq!(sta_line.operand, "SCREEN_MEM + 40");

        // Set `KERNAL_CINT + 3` on `$FF84`, then clear it and check that `KERNAL_IOINIT` returns.
        state
            .apply_user_label_or_address_offset(
                Addr(0xFF84),
                "KERNAL_CINT + 3",
                LabelLocality::Global,
                None,
            )
            .expect("label/offset operation should succeed");
        let jsr_ff84 = state
            .disassembly
            .iter()
            .find(|l| l.address == Addr(0x1003) && !l.bytes.is_empty())
            .expect("disassembly line at $1003 should exist");
        assert_eq!(jsr_ff84.operand, "KERNAL_CINT + 3");

        state.apply_address_offsets(&[(Addr(0xFF84), None)], None);
        assert_eq!(
            state
                .labels
                .get(&loc_ff84)
                .and_then(|v| v.first())
                .map(|l| (&l.name as &str, &l.kind)),
            Some(("KERNAL_IOINIT", &LabelKind::System))
        );
        let jsr_restored = state
            .disassembly
            .iter()
            .find(|l| l.address == Addr(0x1003) && !l.bytes.is_empty())
            .expect("disassembly line at $1003 should exist");
        assert_eq!(jsr_restored.operand, "KERNAL_IOINIT");

        // With `auto_analyze = false`, binding `KERNAL_CHROUT + 1` materializes `KERNAL_CHROUT = $ffd2`
        // for disassembly and reverses cleanly on undo/redo.
        let mut manual = AppState::new();
        manual.set_origin(Addr(0x1000));
        manual.settings.all_labels = true;
        manual.raw_data = vec![0x20, 0xD3, 0xFF, 0x60]; // JSR $FFD3; RTS
        manual.block_types = vec![BlockType::Code; 4];
        manual.load_system_assets();
        let _ = manual.perform_analysis();
        manual.settings.auto_analyze = false;
        assert!(!manual.labels.contains_key(&loc_ffd2));

        let ffd3_sym = manual
            .parse_symbolic_offset_input(
                "KERNAL_CHROUT + 1",
                Addr(0xFFD3),
                OffsetAddressing::Absolute,
                None,
            )
            .expect("valid absolute symbolic offset should parse");
        manual.apply_address_offsets(&[(Addr(0xFFD3), ffd3_sym)], Some(Addr(0x1000)));
        assert!(manual.disassembly.iter().any(|l| {
            l.external_label_address == Some(Addr(0xFFD2)) && l.mnemonic.contains("KERNAL_CHROUT")
        }));
        let manual_jsr = manual
            .disassembly
            .iter()
            .find(|l| l.address == Addr(0x1000) && !l.bytes.is_empty())
            .expect("disassembly line at $1000 should exist");
        assert_eq!(manual_jsr.operand, "KERNAL_CHROUT + 1");

        manual.undo_last_command();
        assert!(!manual.labels.contains_key(&loc_ffd2));
        manual.redo_last_command();
        assert!(manual.labels.contains_key(&loc_ffd2));
    }

    #[test]
    fn test_origin_setter_sync_invariant() {
        use super::super::address_map::RegionKind;

        let mut state = AppState::new();
        state.raw_data = vec![0xEA; 0x100];
        state.block_types = vec![BlockType::Code; 0x100];

        state.set_origin(Addr(0x1000));
        assert_eq!(state.origin(), Addr(0x1000));
        assert_eq!(state.address_map.base_origin, Addr(0x1000));

        // Add a relocated region R1 and user label at Location::Offset(0x40).
        let region = AddressRegion {
            id: RegionId(1),
            file_start: 0x40,
            file_end: 0x80,
            kind: RegionKind::Relocated {
                runtime_origin: Addr(0x0334),
            },
            name: Some("drive".to_string()),
            pre_label: None,
            disallow_inward: false,
            disallow_outward: false,
        };
        let add_cmd = state
            .create_add_region_command(region)
            .expect("valid region should build add command");
        add_cmd.apply(&mut state);
        state.labels.insert(
            Location::Offset(0x40),
            vec![Label {
                name: "reloc_entry".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::Subroutine,
            }],
        );

        let change_cmd = Command::ChangeOrigin {
            new_origin: Addr(0x2000),
            old_origin: state.origin(),
        };
        change_cmd.apply(&mut state);
        assert_eq!(state.origin(), Addr(0x2000));
        assert_eq!(state.address_map.base_origin, Addr(0x2000));
        assert_eq!(
            state.address_map.region_by_id(RegionId(1)).map(|r| r.kind),
            Some(RegionKind::Relocated {
                runtime_origin: Addr(0x0334)
            }),
            "ChangeOrigin must preserve Relocated runtime_origin"
        );
        assert!(
            state.labels.contains_key(&Location::Offset(0x40)),
            "ChangeOrigin must keep Location::Offset keys untouched"
        );

        change_cmd.undo(&mut state);
        assert_eq!(state.origin(), Addr(0x1000));
        assert_eq!(state.address_map.base_origin, Addr(0x1000));
    }

    #[test]
    fn test_load_system_assets_isolation_and_refresh() {
        use super::super::address_map::RegionKind;

        let mut state = AppState::new();
        state.settings.system = System::C64;
        state.settings.all_labels = true;
        state.settings.show_system_comments = true;
        state
            .settings
            .enabled_features
            .insert("Lower Page".to_string(), true);
        // Binary starts at $0300, length $0300 -> $0300..$0600 (covers $0334 and $0400).
        state.set_origin(Addr(0x0300));
        state.raw_data = vec![0xEA; 0x300];
        state.block_types = vec![BlockType::Code; 0x300];

        // Add R1 ($0334 overlay at 0x000..0x040), R2 ($0334 at 0x040..0x080),
        // R3 ($0500, disallow_outward at 0x080..0x0C0), and R4 (NonAddressable at 0x200..0x240).
        for reg in [
            AddressRegion {
                id: RegionId(1),
                file_start: 0x000,
                file_end: 0x040,
                kind: RegionKind::Relocated {
                    runtime_origin: Addr(0x0334),
                },
                name: None,
                pre_label: None,
                disallow_inward: false,
                disallow_outward: false,
            },
            AddressRegion {
                id: RegionId(2),
                file_start: 0x040,
                file_end: 0x080,
                kind: RegionKind::Relocated {
                    runtime_origin: Addr(0x0334),
                },
                name: None,
                pre_label: None,
                disallow_inward: false,
                disallow_outward: false,
            },
            AddressRegion {
                id: RegionId(3),
                file_start: 0x080,
                file_end: 0x0C0,
                kind: RegionKind::Relocated {
                    runtime_origin: Addr(0x0500),
                },
                name: None,
                pre_label: None,
                disallow_inward: true,
                disallow_outward: true,
            },
            AddressRegion {
                id: RegionId(4),
                file_start: 0x200,
                file_end: 0x240,
                kind: RegionKind::NonAddressable,
                name: None,
                pre_label: None,
                disallow_inward: false,
                disallow_outward: false,
            },
        ] {
            let cmd = state
                .create_add_region_command(reg)
                .expect("region should be valid");
            cmd.apply(&mut state);
        }

        state.load_system_assets();

        // No system labels or system comments inside R1, R2, R3, or R4 offsets.
        for off in (0x000..0x0C0).chain(0x200..0x240) {
            let loc = Location::Offset(off);
            assert!(
                !state
                    .labels
                    .get(&loc)
                    .is_some_and(|v| v.iter().any(|l| l.kind == LabelKind::System)),
                "region offset {off:#x} must not receive Base system labels"
            );
            assert!(
                state
                    .annotations
                    .get(loc)
                    .and_then(|e| e.system_comment.as_ref())
                    .is_none(),
                "region offset {off:#x} must not receive Base system comments"
            );
        }

        // ExternalSpace::Isolated(R3) must contain zero host system labels or comments.
        assert!(
            state.labels.keys().all(|loc| !matches!(
                loc,
                Location::External {
                    space: ExternalSpace::Isolated(RegionId(3)),
                    ..
                }
            )),
            "Isolated(R3) must not receive host system labels"
        );
        assert!(state.annotations.iter().all(|(loc, e)| {
            !matches!(
                loc,
                Location::External {
                    space: ExternalSpace::Isolated(RegionId(3)),
                    ..
                }
            ) || e.system_comment.is_none()
        }));

        // Before covering offset 0x100 ($0400 in Base Space), it has SCREEN_MEM system assets.
        let off_0400 = Location::Offset(0x100);
        assert!(
            state
                .labels
                .get(&off_0400)
                .is_some_and(|v| v.iter().any(|l| l.kind == LabelKind::System)),
            "Base Space $0400 must have system label before overlay covers it"
        );

        // Cover offset 0x100..0x140 with R5 -> system assets at Offset(0x100) are cleared!
        let r5 = AddressRegion {
            id: RegionId(5),
            file_start: 0x100,
            file_end: 0x140,
            kind: RegionKind::Relocated {
                runtime_origin: Addr(0x0400),
            },
            name: None,
            pre_label: None,
            disallow_inward: false,
            disallow_outward: false,
        };
        let add_r5 = state
            .create_add_region_command(r5)
            .expect("R5 command should build");
        add_r5.apply(&mut state);
        state.push_command(add_r5);
        assert!(
            !state
                .labels
                .get(&off_0400)
                .is_some_and(|v| v.iter().any(|l| l.kind == LabelKind::System)),
            "covering Base Space $0400 with R5 must clear system labels at Offset(0x100)"
        );

        state.undo_last_command();
        assert!(
            state
                .labels
                .get(&off_0400)
                .is_some_and(|v| v.iter().any(|l| l.kind == LabelKind::System)),
            "undoing R5 must restore Base Space system labels at Offset(0x100)"
        );
    }

    #[test]
    fn test_create_add_region_command_splits_straddling_scopes_and_collapsed_blocks() {
        use super::super::address_map::RegionKind;

        let mut state = AppState::new();
        state.set_origin(Addr(0x0800));
        state.raw_data = vec![0xEA; 0x80];
        state.block_types = vec![BlockType::Code; 0x80];
        state
            .annotations
            .add_scope(
                Location::Offset(0x10),
                0x30,
                &state.address_map,
                state.raw_data.len(),
            )
            .expect("initial test scope should be valid");
        state.collapsed_blocks.push((0x10, 0x30));

        let region = AddressRegion {
            id: RegionId(1),
            file_start: 0x20,
            file_end: 0x40,
            kind: RegionKind::Relocated {
                runtime_origin: Addr(0x0334),
            },
            name: None,
            pre_label: None,
            disallow_inward: false,
            disallow_outward: false,
        };
        let cmd = state
            .create_add_region_command(region)
            .expect("straddling scope/collapsed block should split cleanly");
        cmd.apply(&mut state);
        state.push_command(cmd);

        assert_eq!(state.annotations.scopes().get(&0x10), Some(&0x1F));
        assert_eq!(state.annotations.scopes().get(&0x20), Some(&0x30));
        assert_eq!(state.collapsed_blocks, vec![(0x10, 0x1F), (0x20, 0x30)]);

        state.undo_last_command();
        assert_eq!(state.annotations.scopes().get(&0x10), Some(&0x30));
        assert!(!state.annotations.scopes().contains_key(&0x20));
        assert_eq!(state.collapsed_blocks, vec![(0x10, 0x30)]);
    }

    #[test]
    fn test_create_add_region_rejects_duplicate_pre_label_and_user_label() {
        use super::super::address_map::RegionKind;

        let mut state = AppState::new();
        state.set_origin(Addr(0x0800));
        state.raw_data = vec![0xEA; 0x80];
        state.block_types = vec![BlockType::Code; 0x80];

        // 1. Existing user label "stub_src" -> reject region pre_label "stub_src".
        let set_label = state
            .create_set_user_label_command(Addr(0x0810), "stub_src", LabelLocality::Global)
            .expect("label command should succeed");
        set_label.apply(&mut state);

        let dup_region = AddressRegion {
            id: RegionId(1),
            file_start: 0x20,
            file_end: 0x40,
            kind: RegionKind::Relocated {
                runtime_origin: Addr(0x0334),
            },
            name: None,
            pre_label: Some("stub_src".to_string()),
            disallow_inward: false,
            disallow_outward: false,
        };
        assert!(
            state.create_add_region_command(dup_region).is_err(),
            "region pre_label colliding with user label must fail"
        );

        // 2. Clear user label, add region with pre_label = "stub_src", then reject user label "stub_src".
        let clear_label = state
            .create_set_user_label_command(Addr(0x0810), "", LabelLocality::Global)
            .expect("clearing label should succeed");
        clear_label.apply(&mut state);

        let valid_region = AddressRegion {
            id: RegionId(1),
            file_start: 0x20,
            file_end: 0x40,
            kind: RegionKind::Relocated {
                runtime_origin: Addr(0x0334),
            },
            name: None,
            pre_label: Some("stub_src".to_string()),
            disallow_inward: false,
            disallow_outward: false,
        };
        let add_cmd = state
            .create_add_region_command(valid_region)
            .expect("region pre_label should succeed once user label is cleared");
        add_cmd.apply(&mut state);

        assert!(
            state
                .create_set_user_label_command(Addr(0x0810), "stub_src", LabelLocality::Global)
                .is_err(),
            "user label colliding with existing region pre_label must fail"
        );
    }

    #[test]
    fn test_create_update_region_disallow_outward_migration() {
        use super::super::address_map::RegionKind;

        let mut state = AppState::new();
        state.set_origin(Addr(0x0800));
        state.raw_data = vec![0xEA; 0x80];
        state.block_types = vec![BlockType::Code; 0x80];

        let r3 = AddressRegion {
            id: RegionId(3),
            file_start: 0x20,
            file_end: 0x60,
            kind: RegionKind::Relocated {
                runtime_origin: Addr(0x0500),
            },
            name: Some("drive".to_string()),
            pre_label: None,
            disallow_inward: true,
            disallow_outward: true,
        };
        state
            .create_add_region_command(r3.clone())
            .expect("add R3 should succeed")
            .apply(&mut state);

        let iso_loc = Location::External {
            addr: Addr(0x1800),
            space: ExternalSpace::Isolated(RegionId(3)),
        };
        let base_loc = Location::external_base(Addr(0x1800));

        state.labels.insert(
            iso_loc,
            vec![Label {
                name: "via_port".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::UserDefined,
            }],
        );
        state
            .annotations
            .update(iso_loc, |e| e.user_side_comment = Some("VIA".to_string()));

        // Toggle disallow_outward = false -> migrates isolated entries to ExternalSpace::Base.
        let mut r3_open = r3;
        r3_open.disallow_outward = false;
        let migrate_cmd = state
            .create_update_region_command(r3_open.clone())
            .expect("migrating Isolated(R3) -> Base without conflict should succeed");
        migrate_cmd.apply(&mut state);
        state.push_command(migrate_cmd);

        assert!(!state.labels.contains_key(&iso_loc));
        assert!(state.labels.contains_key(&base_loc));
        assert!(state.annotations.get(iso_loc).is_none());
        assert_eq!(
            state
                .annotations
                .get(base_loc)
                .and_then(|e| e.user_side_comment.as_deref()),
            Some("VIA")
        );

        // Undo restores Isolated(R3).
        state.undo_last_command();
        assert!(state.labels.contains_key(&iso_loc));
        assert!(!state.labels.contains_key(&base_loc));
        assert_eq!(
            state
                .annotations
                .get(iso_loc)
                .and_then(|e| e.user_side_comment.as_deref()),
            Some("VIA")
        );

        // Colliding Base label at $1800 produces a clean error without mutating state.
        state.labels.insert(
            base_loc,
            vec![Label {
                name: "base_1800".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::UserDefined,
            }],
        );
        assert!(
            state.create_update_region_command(r3_open).is_err(),
            "colliding Base label at $1800 must fail migration cleanly"
        );
    }

    #[test]
    fn test_create_remove_region_prunes_dangling_state_and_undoes_cleanly() {
        use super::super::address_map::RegionKind;

        let mut state = AppState::new();
        state.set_origin(Addr(0x0800));
        state.raw_data = vec![0xEA; 0x80];
        state.block_types = vec![BlockType::Code; 0x80];

        let r3 = AddressRegion {
            id: RegionId(3),
            file_start: 0x20,
            file_end: 0x60,
            kind: RegionKind::Relocated {
                runtime_origin: Addr(0x0500),
            },
            name: Some("drive".to_string()),
            pre_label: Some("drive_src".to_string()),
            disallow_inward: true,
            disallow_outward: true,
        };
        state
            .create_add_region_command(r3)
            .expect("add R3 should succeed")
            .apply(&mut state);

        let iso_loc = Location::External {
            addr: Addr(0x1800),
            space: ExternalSpace::Isolated(RegionId(3)),
        };
        state.labels.insert(
            iso_loc,
            vec![Label {
                name: "drv_via".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::UserDefined,
            }],
        );
        state
            .annotations
            .update(iso_loc, |e| e.user_side_comment = Some("VIA".to_string()));
        state.user_excluded_addresses.insert(iso_loc);
        state.annotations.update(Location::Offset(0x02), |e| {
            e.target_region = Some(TargetSpace::Region(RegionId(3)));
            e.operand_offset = Some(SymbolicOffset {
                base: SymbolicOffsetBase::PreLabel(RegionId(3)),
                offset: 1,
                radix: OffsetRadix::Decimal,
            });
        });

        let remove_cmd = state
            .create_remove_region_command(RegionId(3))
            .expect("remove R3 should build cleanup batch");
        remove_cmd.apply(&mut state);
        state.push_command(remove_cmd);

        assert!(state.address_map.region_by_id(RegionId(3)).is_none());
        assert!(!state.labels.contains_key(&iso_loc));
        assert!(state.annotations.get(iso_loc).is_none());
        assert!(!state.user_excluded_addresses.contains(&iso_loc));
        assert!(state.annotations.get(Location::Offset(0x02)).is_none());

        state.undo_last_command();
        assert!(state.address_map.region_by_id(RegionId(3)).is_some());
        assert!(state.labels.contains_key(&iso_loc));
        assert!(state.annotations.get(iso_loc).is_some());
        assert!(state.user_excluded_addresses.contains(&iso_loc));
        let restored = state
            .annotations
            .get(Location::Offset(0x02))
            .expect("restored annotation must exist");
        assert_eq!(
            restored.target_region,
            Some(TargetSpace::Region(RegionId(3)))
        );
        assert_eq!(
            restored.operand_offset.map(|s| s.base),
            Some(SymbolicOffsetBase::PreLabel(RegionId(3)))
        );
    }

    #[test]
    fn test_create_remove_region_restores_base_system_labels_with_isolated_state() {
        use super::super::address_map::RegionKind;
        use super::super::types::XRefKind;

        let mut state = AppState::new();
        state.settings.system = System::C64;
        state.settings.all_labels = true;
        state
            .settings
            .enabled_features
            .insert("Lower Page".to_string(), true);
        state.set_origin(Addr(0x03E0));
        state.raw_data = vec![0xEA; 0x40];
        state.block_types = vec![BlockType::Code; 0x40];
        state.load_system_assets();

        // `$0400` is offset 0x20 from `$03E0` and should have a C64 system label initially.
        let screen_loc = Location::Offset(0x20);
        assert!(
            state
                .labels
                .get(&screen_loc)
                .is_some_and(|ls| ls.iter().any(|l| l.kind == LabelKind::System)),
            "C64 Base Space $0400 must start with a system label"
        );

        let r3 = AddressRegion {
            id: RegionId(3),
            file_start: 0x10,
            file_end: 0x30,
            kind: RegionKind::Relocated {
                runtime_origin: Addr(0x0500),
            },
            name: Some("drive".to_string()),
            pre_label: Some("drive_src".to_string()),
            disallow_inward: true,
            disallow_outward: true,
        };
        let add_cmd = state
            .create_add_region_command(r3)
            .expect("add R3 covering $0400 should succeed");
        add_cmd.apply(&mut state);
        assert!(
            !state.labels.contains_key(&screen_loc),
            "adding R3 over $0400 must clear Base Space system label"
        );

        // Seed Isolated(R3) label + pre_label_xrefs so SetAnalysisData runs inside remove batch.
        let iso_loc = Location::External {
            addr: Addr(0x1800),
            space: ExternalSpace::Isolated(RegionId(3)),
        };
        state.labels.insert(
            iso_loc,
            vec![Label {
                name: "drv_via".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::UserDefined,
            }],
        );
        state.cross_refs.insert(
            Location::PreLabel(RegionId(3)),
            vec![XRef::new_with_offset(Addr(0x03E0), 0, XRefKind::Read)],
        );

        let remove_cmd = state
            .create_remove_region_command(RegionId(3))
            .expect("remove R3 should build cleanup batch");
        remove_cmd.apply(&mut state);
        state.push_command(remove_cmd);

        assert!(!state.labels.contains_key(&iso_loc));
        assert!(
            !state
                .cross_refs
                .contains_key(&Location::PreLabel(RegionId(3)))
        );
        assert!(
            state
                .labels
                .get(&screen_loc)
                .is_some_and(|ls| ls.iter().any(|l| l.kind == LabelKind::System)),
            "removing R3 with Isolated state must still restore Base Space $0400 system label"
        );

        state.undo_last_command();
        assert!(state.labels.contains_key(&iso_loc));
        assert!(
            state
                .cross_refs
                .contains_key(&Location::PreLabel(RegionId(3)))
        );
        assert!(
            !state.labels.contains_key(&screen_loc),
            "undoing remove R3 must strip Base Space $0400 system label again"
        );
    }

    #[test]
    fn test_disallow_outward_migration_preserves_system_labels_and_rejects_all_field_conflicts() {
        use super::super::address_map::RegionKind;

        let mut state = AppState::new();
        state.settings.system = System::C64;
        state.settings.all_labels = true;
        state
            .settings
            .enabled_features
            .insert("Lower Page".to_string(), true);
        state.set_origin(Addr(0x0800));
        state.raw_data = vec![0xEA; 0x80];
        state.block_types = vec![BlockType::Code; 0x80];

        let r3 = AddressRegion {
            id: RegionId(3),
            file_start: 0x20,
            file_end: 0x60,
            kind: RegionKind::Relocated {
                runtime_origin: Addr(0x0500),
            },
            name: Some("drive".to_string()),
            pre_label: None,
            disallow_inward: true,
            disallow_outward: true,
        };
        state
            .create_add_region_command(r3.clone())
            .expect("add R3 should succeed")
            .apply(&mut state);
        state.load_system_assets();

        let iso_loc = Location::External {
            addr: Addr(0x0400),
            space: ExternalSpace::Isolated(RegionId(3)),
        };
        let base_loc = Location::external_base(Addr(0x0400));

        // Base already has a C64 Lower Page System label at $0400; Isolated has a User label.
        let initial_sys_name = state
            .labels
            .get(&base_loc)
            .and_then(|ls| ls.iter().find(|l| l.kind == LabelKind::System))
            .map(|l| l.name.clone())
            .expect("C64 Lower Page must populate system label at External($0400)");
        state.labels.insert(
            iso_loc,
            vec![Label {
                name: "drv_buf".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::UserDefined,
            }],
        );
        state.annotations.update(iso_loc, |e| {
            e.immediate_format = Some(ImmediateFormat::Hex);
        });
        state.annotations.update(base_loc, |e| {
            e.immediate_format = Some(ImmediateFormat::Binary);
        });

        let mut r3_open = r3;
        r3_open.disallow_outward = false;
        assert!(
            state.create_update_region_command(r3_open.clone()).is_err(),
            "distinct immediate_format on destination must reject migration"
        );

        // Also verify operand_offset, enum_usage, and target_region conflict detection.
        state
            .annotations
            .update(base_loc, |e| e.immediate_format = None);
        state
            .annotations
            .update(iso_loc, |e| e.immediate_format = None);
        state
            .annotations
            .update(iso_loc, |e| e.enum_usage = Some("Colors".to_string()));
        state
            .annotations
            .update(base_loc, |e| e.enum_usage = Some("Other".to_string()));
        assert!(
            state.create_update_region_command(r3_open.clone()).is_err(),
            "distinct enum_usage on destination must reject migration"
        );

        state.annotations.update(iso_loc, |e| e.enum_usage = None);
        state.annotations.update(base_loc, |e| e.enum_usage = None);
        state.annotations.update(iso_loc, |e| {
            e.operand_offset = Some(SymbolicOffset {
                base: SymbolicOffsetBase::Location(Location::Offset(0)),
                offset: 1,
                radix: OffsetRadix::Decimal,
            });
        });
        state.annotations.update(base_loc, |e| {
            e.operand_offset = Some(SymbolicOffset {
                base: SymbolicOffsetBase::Location(Location::Offset(0)),
                offset: 2,
                radix: OffsetRadix::Decimal,
            });
        });
        assert!(
            state.create_update_region_command(r3_open.clone()).is_err(),
            "distinct operand_offset on destination must reject migration"
        );

        state
            .annotations
            .update(iso_loc, |e| e.operand_offset = None);
        state
            .annotations
            .update(base_loc, |e| e.operand_offset = None);
        state
            .annotations
            .update(iso_loc, |e| e.target_region = Some(TargetSpace::Base));
        state.annotations.update(base_loc, |e| {
            e.target_region = Some(TargetSpace::Region(RegionId(3)));
        });
        assert!(
            state.create_update_region_command(r3_open.clone()).is_err(),
            "distinct target_region on destination must reject migration"
        );

        // Clear conflict -> migration preserves the System label alongside drv_buf (User).
        state
            .annotations
            .update(iso_loc, |e| e.target_region = None);
        state
            .annotations
            .update(base_loc, |e| e.target_region = None);
        let cmd = state
            .create_update_region_command(r3_open)
            .expect("non-conflicting migration with System label on destination must succeed");
        cmd.apply(&mut state);
        state.push_command(cmd);

        let merged = state
            .labels
            .get(&base_loc)
            .expect("destination must contain merged labels");
        assert!(
            merged
                .iter()
                .any(|l| l.name == initial_sys_name && l.kind == LabelKind::System)
        );
        assert!(
            merged
                .iter()
                .any(|l| l.name == "drv_buf" && l.kind == LabelKind::User)
        );

        state.undo_last_command();
        let base_restored = state
            .labels
            .get(&base_loc)
            .expect("undo must restore destination System label");
        assert_eq!(base_restored.len(), 1);
        assert_eq!(base_restored[0].name, initial_sys_name);
        assert!(state.labels.contains_key(&iso_loc));
    }

    #[test]
    fn test_symbolic_offset_pre_label_suggest_parse_and_format() {
        use super::super::address_map::RegionKind;

        let mut state = AppState::new();
        // Base [0, 4) @ $0801: LDA $0804,X (BD 04 08), NOP -> physical R1 start is $0805!
        // R1 [4, 8) @ $0334: pre_label = "stub_src", RTS
        // R2 [8, 12) @ $0334: (ambiguous overlay)
        state.raw_data = vec![
            0xBD, 0x04, 0x08, 0xEA, // Base [0, 4) @ $0801..=$0804
            0x60, 0xEA, 0xEA, 0xEA, // R1 [4, 8) @ $0334 (phys $0805)
            0x60, 0xEA, 0xEA, 0xEA, // R2 [8, 12) @ $0334
        ];
        state.block_types = vec![BlockType::Code; state.raw_data.len()];
        state.address_map = AddressMap::try_new(
            Addr(0x0801),
            vec![
                AddressRegion {
                    id: RegionId(1),
                    file_start: 4,
                    file_end: 8,
                    kind: RegionKind::Relocated {
                        runtime_origin: Addr(0x0334),
                    },
                    name: Some("R1".to_string()),
                    pre_label: Some("stub_src".to_string()),
                    disallow_inward: false,
                    disallow_outward: false,
                },
                AddressRegion {
                    id: RegionId(2),
                    file_start: 8,
                    file_end: 12,
                    kind: RegionKind::Relocated {
                        runtime_origin: Addr(0x0334),
                    },
                    name: Some("R2".to_string()),
                    pre_label: None,
                    disallow_inward: false,
                    disallow_outward: false,
                },
            ],
            state.raw_data.len(),
        )
        .expect("valid address map");

        // 1. Suggests `stub_src - 1` for LDA $0804,X at $0801
        let suggestion = state.suggest_symbolic_offset(
            Some(Addr(0x0801)),
            Addr(0x0804),
            OffsetAddressing::Absolute,
        );
        assert_eq!(suggestion.expression, "stub_src - 1");

        // 2. Parses `stub_src - 1` into SymbolicOffsetBase::PreLabel(R1) and formats back
        let parsed = state
            .parse_symbolic_offset_input(
                "stub_src - 1",
                Addr(0x0804),
                OffsetAddressing::Absolute,
                None,
            )
            .expect("stub_src - 1 must parse")
            .expect("non-zero offset");
        assert_eq!(parsed.base, SymbolicOffsetBase::PreLabel(RegionId(1)));
        assert_eq!(parsed.offset, -1);
        assert_eq!(
            state.format_symbolic_offset(parsed, Some(Addr(0x0801)), OffsetAddressing::Absolute),
            "stub_src - 1"
        );

        // 3. Rejects ambiguous numeric base `$0334`
        let ambig_err = state.parse_symbolic_offset_input(
            "$0334 + 1",
            Addr(0x0335),
            OffsetAddressing::Absolute,
            None,
        );
        assert!(ambig_err.is_err(), "Ambiguous numeric base $0334 must fail");

        // 4. finalize_symbolic_mutation_batch with auto_analyze = false must NOT materialize host
        //    system_labels onto Isolated external locations
        state.settings.auto_analyze = false;
        state.system_labels.insert(
            Addr(0x0400),
            vec![Label {
                name: "SCREEN_MEM".to_string(),
                kind: LabelKind::System,
                label_type: LabelType::Predefined,
            }],
        );
        let iso_400 = Location::external_isolated(Addr(0x0400), RegionId(1));
        state.apply_operand_offsets(&[(
            Addr(0x0801),
            Some(SymbolicOffset {
                base: SymbolicOffsetBase::Location(iso_400),
                offset: 1,
                radix: OffsetRadix::Decimal,
            }),
        )]);
        assert!(
            !state.labels.contains_key(&iso_400),
            "Isolated location must not receive Base host system labels"
        );
    }

    #[test]
    fn test_resolve_vice_pc_from_memory_does_not_read_past_exclusive_span_end() {
        use crate::state::RegionKind;

        let mut state = AppState::new();
        // Base [0..2), R1 [2..4) @ $0334 ([A9 11]), R2 [4..6) @ $0400 ([FF FF]),
        // R3 [6..8) @ $0334 ([A9 11]), R4 [8..10) @ $0500 ([22 33]).
        // R1 and R3 contain identical bytes `[A9, 11]`; only the byte at `span_end` differs.
        let raw = vec![0xEA, 0xEA, 0xA9, 0x11, 0xFF, 0xFF, 0xA9, 0x11, 0x22, 0x33];
        state.load_binary(Addr(0x0800), raw).expect("load fixture");
        state.block_types = vec![BlockType::Code; 10];
        for (id, start, end, origin) in [
            (1, 2, 4, 0x0334),
            (2, 4, 6, 0x0400),
            (3, 6, 8, 0x0334),
            (4, 8, 10, 0x0500),
        ] {
            state
                .create_add_region_command(AddressRegion {
                    id: RegionId(id),
                    file_start: start,
                    file_end: end,
                    kind: RegionKind::Relocated {
                        runtime_origin: Addr(origin),
                    },
                    name: None,
                    pre_label: None,
                    disallow_inward: false,
                    disallow_outward: false,
                })
                .expect("add region")
                .apply(&mut state);
        }

        // Live RAM at $0334 has `[A9, 11, 22]`. Because `span_end` is exclusive, R3 must NOT
        // read `raw_data[8]` (`0x22` in R4), so R1 and R3 must tie 2/2 as Ambiguous.
        let res = state.resolve_vice_pc_from_memory(Addr(0x0334), 0x0334, &[0xA9, 0x11, 0x22]);
        assert_eq!(
            res,
            VicePcResolution::Ambiguous {
                status: "Ambiguous PC ($0334: R1 / R3)".to_string(),
            }
        );
    }

    #[test]
    fn test_disallow_outward_true_to_false_migrates_exclusions_and_symbolic_offsets_and_undoes() {
        use crate::commands::Command;
        use crate::state::RegionKind;

        let mut state = AppState::new();
        // Base [0..10) @ $0800; R1 [10..20) @ $0334 with disallow_outward = true.
        state
            .load_binary(Addr(0x0800), vec![0xEA; 20])
            .expect("load fixture");
        state.block_types = vec![BlockType::Code; 20];
        let r1 = AddressRegion {
            id: RegionId(1),
            file_start: 10,
            file_end: 20,
            kind: RegionKind::Relocated {
                runtime_origin: Addr(0x0334),
            },
            name: None,
            pre_label: None,
            disallow_inward: false,
            disallow_outward: true,
        };
        state
            .create_add_region_command(r1.clone())
            .expect("add R1")
            .apply(&mut state);

        let iso_0802 = Location::external_isolated(Addr(0x0802), RegionId(1));
        let iso_0805 = Location::external_isolated(Addr(0x0805), RegionId(1));
        state.user_excluded_addresses.insert(iso_0802);
        state.annotations.update(Location::Offset(10), |e| {
            e.operand_offset = Some(SymbolicOffset {
                base: SymbolicOffsetBase::Location(iso_0802),
                offset: 1,
                radix: OffsetRadix::Decimal,
            });
        });
        state.annotations.update(iso_0805, |e| {
            e.address_offset = Some(SymbolicOffset {
                base: SymbolicOffsetBase::Location(iso_0802),
                offset: 3,
                radix: OffsetRadix::Decimal,
            });
        });

        let mut r1_open = r1;
        r1_open.disallow_outward = false;
        let cmd = state
            .create_update_region_command(r1_open)
            .expect("update R1 disallow_outward -> false");
        cmd.apply(&mut state);

        // Excluded address & offset bases migrated from Isolated(R1) -> Base Offset(2) / Offset(5).
        assert!(
            !state.user_excluded_addresses.contains(&iso_0802)
                && state.user_excluded_addresses.contains(&Location::Offset(2)),
            "user_excluded_addresses must migrate from Isolated(R1) to Base Offset(2)"
        );
        assert_eq!(
            state
                .annotations
                .get(Location::Offset(10))
                .and_then(|e| e.operand_offset)
                .map(|s| s.base),
            Some(SymbolicOffsetBase::Location(Location::Offset(2)))
        );
        assert!(
            state.annotations.get(iso_0805).is_none(),
            "old Isolated key must be cleared"
        );
        let migrated_sym = state
            .annotations
            .get(Location::Offset(5))
            .and_then(|e| e.address_offset)
            .expect("address_offset must migrate to Base Offset(5)");
        assert_eq!(
            migrated_sym.base,
            SymbolicOffsetBase::Location(Location::Offset(2))
        );

        // Undo must restore Isolated(R1) state cleanly.
        if let Command::Batch(ref cmds) = cmd {
            for c in cmds.iter().rev() {
                c.undo(&mut state);
            }
        } else {
            cmd.undo(&mut state);
        }
        assert!(
            state.user_excluded_addresses.contains(&iso_0802)
                && !state.user_excluded_addresses.contains(&Location::Offset(2))
        );
        assert!(state.annotations.get(iso_0805).is_some());
    }

    #[test]
    fn test_non_addressable_region_removes_contained_scope() {
        use crate::state::RegionKind;

        let mut state = AppState::new();
        state
            .load_binary(Addr(0x0800), vec![0xEA; 24])
            .expect("load fixture");
        state.block_types = vec![BlockType::Code; 24];
        state
            .annotations
            .add_scope(
                Location::Offset(8),
                12,
                &state.address_map,
                state.raw_data.len(),
            )
            .expect("scope in Base Space");

        let cmd = state
            .create_add_region_command(AddressRegion {
                id: RegionId(1),
                file_start: 6,
                file_end: 16,
                kind: RegionKind::NonAddressable,
                name: None,
                pre_label: None,
                disallow_inward: false,
                disallow_outward: false,
            })
            .expect("create NonAddressable region");
        cmd.apply(&mut state);

        assert!(
            state.annotations.scopes().is_empty(),
            "scope inside NonAddressable region must be removed"
        );
    }

    #[test]
    fn test_resolve_vice_pc_from_memory_prefers_higher_match_ratio() {
        use crate::state::RegionKind;

        let mut state = AppState::new();
        // R1 [0..4) @ $0334 (exact 4-byte match `[A9, 11, A2, 22]`)
        // R2 [4..20) @ $0334 (16-byte region with 5 matching bytes and 11 mismatches)
        let mut raw = vec![0xA9, 0x11, 0xA2, 0x22];
        raw.extend_from_slice(&[0xA9, 0x11, 0xA2, 0x22, 0xEA]);
        raw.extend_from_slice(&[0x00; 11]);
        state.load_binary(Addr(0x0800), raw).expect("load fixture");
        state.block_types = vec![BlockType::Code; 20];
        for (id, s, e) in [(1, 0, 4), (2, 4, 20)] {
            state
                .create_add_region_command(AddressRegion {
                    id: RegionId(id),
                    file_start: s,
                    file_end: e,
                    kind: RegionKind::Relocated {
                        runtime_origin: Addr(0x0334),
                    },
                    name: None,
                    pre_label: None,
                    disallow_inward: false,
                    disallow_outward: false,
                })
                .expect("add region")
                .apply(&mut state);
        }

        let mut live = vec![0xFF; 16];
        live[0..4].copy_from_slice(&[0xA9, 0x11, 0xA2, 0x22]);
        live[4] = 0xEA;
        let res = state.resolve_vice_pc_from_memory(Addr(0x0334), 0x0334, &live);
        assert_eq!(
            res,
            VicePcResolution::Unique(0),
            "4/4 (100%) match in R1 must beat 5/16 match in R2"
        );
    }

    #[test]
    fn test_resolve_addr_in_same_space_base_and_relocated_and_errors() {
        use crate::state::RegionKind;

        let mut state = AppState::new();
        state
            .load_binary(Addr(0x0800), vec![0xEA; 0x30])
            .expect("load fixture");
        state.block_types = vec![BlockType::Code; 0x30];
        state
            .create_add_region_command(AddressRegion {
                id: RegionId(1),
                file_start: 0x10,
                file_end: 0x20,
                kind: RegionKind::Relocated {
                    runtime_origin: Addr(0x0334),
                },
                name: None,
                pre_label: None,
                disallow_inward: false,
                disallow_outward: false,
            })
            .expect("add R1")
            .apply(&mut state);
        state
            .create_add_region_command(AddressRegion {
                id: RegionId(2),
                file_start: 0x20,
                file_end: 0x24,
                kind: RegionKind::NonAddressable,
                name: None,
                pre_label: None,
                disallow_inward: false,
                disallow_outward: false,
            })
            .expect("add R2")
            .apply(&mut state);

        // Base space gap [0x00..0x10)
        assert_eq!(
            state.resolve_addr_in_same_space(0x02, Addr(0x080F)),
            Ok(0x0F)
        );
        assert!(
            state
                .resolve_addr_in_same_space(0x02, Addr(0x07FF))
                .is_err_and(|e| e.contains("before binary origin"))
        );
        assert!(
            state
                .resolve_addr_in_same_space(0x02, Addr(0x0830))
                .is_err_and(|e| e.contains("exceeds binary end"))
        );
        assert!(
            state
                .resolve_addr_in_same_space(0x02, Addr(0x0810))
                .is_err_and(|e| e.contains("Address Region boundaries"))
        );

        // Relocated region R1 [0x10..0x20) mapped to $0334..=$0343
        assert_eq!(
            state.resolve_addr_in_same_space(0x10, Addr(0x0334)),
            Ok(0x10)
        );
        assert_eq!(
            state.resolve_addr_in_same_space(0x10, Addr(0x0343)),
            Ok(0x1F)
        );
        assert!(
            state
                .resolve_addr_in_same_space(0x10, Addr(0x0344))
                .is_err_and(|e| e.contains("outside region R1 ($0334-$0343)"))
        );

        // Non-addressable region R2
        assert!(
            state
                .resolve_addr_in_same_space(0x20, Addr(0x0820))
                .is_err_and(|e| e.contains("non-addressable"))
        );
    }

    #[test]
    fn test_create_update_scope_command_range_label_undo_and_validation() {
        use crate::state::RegionKind;

        let mut state = AppState::new();
        state
            .load_binary(Addr(0x0800), vec![0xEA; 0x30])
            .expect("load fixture");
        state.block_types = vec![BlockType::Code; 0x30];
        state
            .create_add_scope_command(0x04, 0x08)
            .expect("add initial scope")
            .command
            .apply(&mut state);
        state
            .create_add_scope_command(0x10, 0x14)
            .expect("add second scope")
            .command
            .apply(&mut state);
        state
            .create_add_region_command(AddressRegion {
                id: RegionId(1),
                file_start: 0x20,
                file_end: 0x28,
                kind: RegionKind::Relocated {
                    runtime_origin: Addr(0x0334),
                },
                name: None,
                pre_label: None,
                disallow_inward: false,
                disallow_outward: false,
            })
            .expect("add R1")
            .apply(&mut state);

        // 1. No-op returns command = None.
        let noop = state
            .create_update_scope_command(0x04, 0x04, 0x08, &ScopeLabelUpdate::Unchanged)
            .expect("noop update");
        assert!(noop.command.is_none());
        assert_eq!(noop.start_addr, Addr(0x0804));
        assert_eq!(noop.end_addr, Addr(0x0808));

        // 2. End-only update preserves existing label at old_start.
        let end_only = state
            .create_update_scope_command(0x04, 0x04, 0x0A, &ScopeLabelUpdate::Unchanged)
            .expect("end-only update");
        let cmd_end = end_only.command.expect("should produce AddScope command");
        cmd_end.apply(&mut state);
        assert_eq!(state.annotations.scopes().get(&0x04), Some(&0x0A));
        assert_eq!(state.labels[&Location::Offset(0x04)][0].name, "scope_0804");
        cmd_end.undo(&mut state);
        assert_eq!(state.annotations.scopes().get(&0x04), Some(&0x08));

        // 3. Moving start + setting label creates an atomic Command::Batch that undoes cleanly.
        let move_and_label = state
            .create_update_scope_command(
                0x04,
                0x02,
                0x0C,
                &ScopeLabelUpdate::Set(Some("main_loop".to_string())),
            )
            .expect("move and label update");
        assert_eq!(move_and_label.start_addr, Addr(0x0802));
        assert_eq!(move_and_label.end_addr, Addr(0x080C));
        let cmd_batch = move_and_label.command.expect("should produce Batch");
        cmd_batch.apply(&mut state);
        assert!(!state.annotations.scopes().contains_key(&0x04));
        assert_eq!(state.annotations.scopes().get(&0x02), Some(&0x0C));
        assert_eq!(state.labels[&Location::Offset(0x02)][0].name, "main_loop");
        cmd_batch.undo(&mut state);
        assert_eq!(state.annotations.scopes().get(&0x04), Some(&0x08));
        assert!(!state.annotations.scopes().contains_key(&0x02));
        assert!(!state.labels.contains_key(&Location::Offset(0x02)));

        // 4. Moving start with Unchanged auto-generates scope_XXXX when unlabeled,
        //    or keeps existing label when target already has one.
        let move_unlabeled = state
            .create_update_scope_command(0x04, 0x03, 0x08, &ScopeLabelUpdate::Unchanged)
            .expect("move to unlabeled start");
        let cmd_unlabeled = move_unlabeled.command.expect("batch expected");
        cmd_unlabeled.apply(&mut state);
        assert_eq!(state.labels[&Location::Offset(0x03)][0].name, "scope_0803");
        cmd_unlabeled.undo(&mut state);

        state
            .create_set_user_label_command_at(
                Location::Offset(0x02),
                "existing_entry",
                LabelLocality::Global,
            )
            .expect("set label at 0x02")
            .apply(&mut state);
        let move_labeled = state
            .create_update_scope_command(0x04, 0x02, 0x08, &ScopeLabelUpdate::Unchanged)
            .expect("move to already labeled start");
        let cmd_labeled = move_labeled.command.expect("move command");
        cmd_labeled.apply(&mut state);
        assert_eq!(
            state.labels[&Location::Offset(0x02)][0].name,
            "existing_entry"
        );
        cmd_labeled.undo(&mut state);

        // 5. Validation errors: inverted, overlap, region boundary, duplicate label, invalid label.
        assert!(
            state
                .create_update_scope_command(0x04, 0x09, 0x08, &ScopeLabelUpdate::Unchanged)
                .is_err_and(|e| e.contains("invalid"))
        );
        assert!(
            state
                .create_update_scope_command(0x04, 0x04, 0x10, &ScopeLabelUpdate::Unchanged)
                .is_err_and(|e| e.contains("overlaps"))
        );
        assert!(
            state
                .create_update_scope_command(0x04, 0x04, 0x22, &ScopeLabelUpdate::Unchanged)
                .is_err_and(|e| e.contains("Address Region boundaries"))
        );
        assert!(
            state
                .create_update_scope_command(
                    0x04,
                    0x04,
                    0x08,
                    &ScopeLabelUpdate::Set(Some("scope_0810".to_string()))
                )
                .is_err_and(|e| e.contains("already exists"))
        );
        assert!(
            state
                .create_update_scope_command(
                    0x04,
                    0x04,
                    0x08,
                    &ScopeLabelUpdate::Set(Some("1bad".to_string()))
                )
                .is_err_and(|e| e.contains("Invalid label"))
        );
    }

    #[test]
    fn test_default_scope_label_avoids_overlay_collision() {
        use super::super::address_map::RegionKind;

        let mut state = AppState::new();
        state
            .load_binary(Addr(0x0801), vec![0xEA; 0x40])
            .expect("load fixture");
        state.block_types = vec![BlockType::Code; 0x40];
        for (id, s, e) in [(1, 0x10, 0x20), (2, 0x20, 0x30)] {
            state
                .create_add_region_command(AddressRegion {
                    id: RegionId(id),
                    file_start: s,
                    file_end: e,
                    kind: RegionKind::Relocated {
                        runtime_origin: Addr(0x0334),
                    },
                    name: None,
                    pre_label: None,
                    disallow_inward: false,
                    disallow_outward: false,
                })
                .expect("add region")
                .apply(&mut state);
        }

        state
            .create_add_scope_command(0x10, 0x18)
            .expect("scope in R1")
            .command
            .apply(&mut state);
        state
            .create_add_scope_command(0x20, 0x28)
            .expect("scope in R2 at same runtime address must disambiguate")
            .command
            .apply(&mut state);

        assert_eq!(state.labels[&Location::Offset(0x10)][0].name, "scope_0334");
        assert_eq!(
            state.labels[&Location::Offset(0x20)][0].name,
            "scope_0334_r2"
        );
    }

    #[test]
    fn test_update_region_excludes_system_labels_prunes_dangling_and_migrates_new_bounds() {
        use super::super::address_map::RegionKind;

        // (a) `true -> false` migration with `user_excluded_addresses` at C64 `$D020` clears C64 system label and restores on Undo.
        let mut state = AppState::new();
        state
            .load_binary(Addr(0x0800), vec![0x8D, 0x20, 0xD0, 0x60, 0xEA, 0xEA])
            .expect("load fixture");
        state.block_types = vec![BlockType::Code; 6];
        let r1 = AddressRegion {
            id: RegionId(1),
            file_start: 0,
            file_end: 4,
            kind: RegionKind::Relocated {
                runtime_origin: Addr(0x0334),
            },
            name: None,
            pre_label: Some("stub_src".to_string()),
            disallow_inward: false,
            disallow_outward: true,
        };
        state
            .create_add_region_command(r1.clone())
            .expect("add R1")
            .apply(&mut state);

        let iso_d020 = Location::external_isolated(Addr(0xD020), RegionId(1));
        let base_d020 = Location::external_base(Addr(0xD020));
        state.user_excluded_addresses.insert(iso_d020);

        let mut r1_open = r1;
        r1_open.disallow_outward = false;
        let open_cmd = state
            .create_update_region_command(r1_open)
            .expect("toggle disallow_outward false");
        open_cmd.apply(&mut state);
        state.push_command(open_cmd);
        assert!(state.user_excluded_addresses.contains(&base_d020));
        assert!(state.excluded_addresses.contains(&Addr(0xD020)));
        assert!(!state.labels.contains_key(&base_d020));

        state.undo_last_command();
        assert!(state.user_excluded_addresses.contains(&iso_d020));
        assert!(!state.user_excluded_addresses.contains(&base_d020));

        // (b) Clearing `pre_label` / converting to `NonAddressable` prunes PreLabel + TargetSpace::Region + Isolated and restores on Undo.
        let iso_1800 = Location::external_isolated(Addr(0x1800), RegionId(1));
        state.annotations.update(Location::Offset(4), |e| {
            e.operand_offset = Some(SymbolicOffset {
                base: SymbolicOffsetBase::PreLabel(RegionId(1)),
                offset: 1,
                radix: OffsetRadix::Decimal,
            });
            e.target_region = Some(TargetSpace::Region(RegionId(1)));
        });
        state.annotations.update(Location::Offset(0), |e| {
            e.operand_offset = Some(SymbolicOffset {
                base: SymbolicOffsetBase::Location(iso_1800),
                offset: 1,
                radix: OffsetRadix::Decimal,
            });
        });
        let r1_na = AddressRegion {
            id: RegionId(1),
            file_start: 0,
            file_end: 4,
            kind: RegionKind::NonAddressable,
            name: None,
            pre_label: None,
            disallow_inward: true,
            disallow_outward: true,
        };
        let na_cmd = state
            .create_update_region_command(r1_na)
            .expect("convert R1 to NonAddressable");
        na_cmd.apply(&mut state);
        state.push_command(na_cmd);
        let updated_r1 = state.address_map.region_by_id(RegionId(1)).expect("R1");
        assert!(!updated_r1.disallow_inward && !updated_r1.disallow_outward);
        assert!(
            state
                .annotations
                .get(Location::Offset(4))
                .is_none_or(|e| e.operand_offset.is_none() && e.target_region.is_none())
        );
        assert!(
            state
                .annotations
                .get(Location::Offset(0))
                .is_none_or(|e| e.operand_offset.is_none())
        );
        state.undo_last_command();
        assert!(
            state
                .annotations
                .get(Location::Offset(4))
                .and_then(|e| e.target_region)
                == Some(TargetSpace::Region(RegionId(1)))
        );

        // (c) `false -> true` combined with resize migrates externals referenced by `new` bounds (not `old`).
        let mut s2 = AppState::new();
        // [0..4): STA $1800; [4..8): STA $1801
        s2.load_binary(
            Addr(0x0800),
            vec![0x8D, 0x00, 0x18, 0x60, 0x8D, 0x01, 0x18, 0x60],
        )
        .expect("load fixture");
        s2.block_types = vec![BlockType::Code; 8];
        let r_move = AddressRegion {
            id: RegionId(1),
            file_start: 0,
            file_end: 4,
            kind: RegionKind::Relocated {
                runtime_origin: Addr(0x0334),
            },
            name: None,
            pre_label: None,
            disallow_inward: false,
            disallow_outward: false,
        };
        s2.create_add_region_command(r_move.clone())
            .expect("add R1")
            .apply(&mut s2);
        s2.perform_analysis();
        s2.create_set_user_label_command_at(
            Location::external_base(Addr(0x1800)),
            "old_ext",
            LabelLocality::Global,
        )
        .expect("label 1800")
        .apply(&mut s2);
        s2.create_set_user_label_command_at(
            Location::external_base(Addr(0x1801)),
            "new_ext",
            LabelLocality::Global,
        )
        .expect("label 1801")
        .apply(&mut s2);

        let mut r_moved_iso = r_move;
        r_moved_iso.file_start = 4;
        r_moved_iso.file_end = 8;
        r_moved_iso.disallow_outward = true;
        s2.create_update_region_command(r_moved_iso)
            .expect("move R1 to [4..8) with disallow_outward=true")
            .apply(&mut s2);
        assert!(
            s2.labels
                .contains_key(&Location::external_base(Addr(0x1800))),
            "old span external $1800 must stay in Base Space"
        );
        assert!(
            s2.labels
                .contains_key(&Location::external_isolated(Addr(0x1801), RegionId(1))),
            "new span external $1801 must migrate to Isolated(R1)"
        );
    }

    #[test]
    fn test_validate_target_region_pin_rejects_isolated_and_non_addressable() {
        use super::super::address_map::RegionKind;

        let mut state = AppState::new();
        state
            .load_binary(Addr(0x0800), vec![0xEA; 24])
            .expect("load fixture");
        state.block_types = vec![BlockType::Code; 24];
        state
            .create_add_region_command(AddressRegion {
                id: RegionId(1),
                file_start: 4,
                file_end: 8,
                kind: RegionKind::Relocated {
                    runtime_origin: Addr(0x0334),
                },
                name: None,
                pre_label: None,
                disallow_inward: true,
                disallow_outward: false,
            })
            .expect("add R1")
            .apply(&mut state);
        state
            .create_add_region_command(AddressRegion {
                id: RegionId(2),
                file_start: 8,
                file_end: 12,
                kind: RegionKind::Relocated {
                    runtime_origin: Addr(0x0400),
                },
                name: None,
                pre_label: None,
                disallow_inward: false,
                disallow_outward: true,
            })
            .expect("add R2")
            .apply(&mut state);
        state
            .create_add_region_command(AddressRegion {
                id: RegionId(3),
                file_start: 12,
                file_end: 16,
                kind: RegionKind::NonAddressable,
                name: None,
                pre_label: None,
                disallow_inward: false,
                disallow_outward: false,
            })
            .expect("add R3")
            .apply(&mut state);

        assert!(
            state
                .validate_target_region_pin(
                    Location::Offset(0),
                    Some(TargetSpace::Region(RegionId(1)))
                )
                .is_err_and(|e| e.contains("inward-isolated"))
        );
        assert!(
            state
                .validate_target_region_pin(Location::Offset(8), Some(TargetSpace::Base))
                .is_err_and(|e| e.contains("outward-isolated"))
        );
        assert!(
            state
                .validate_target_region_pin(
                    Location::Offset(0),
                    Some(TargetSpace::Region(RegionId(3)))
                )
                .is_err_and(|e| e.contains("non-addressable"))
        );
        assert!(
            state
                .validate_target_region_pin(Location::Offset(12), Some(TargetSpace::Base))
                .is_err_and(|e| e.contains("non-addressable"))
        );
        assert!(
            state
                .validate_target_region_pin(
                    Location::Offset(0),
                    Some(TargetSpace::Region(RegionId(2)))
                )
                .is_ok()
        );
    }

    #[test]
    fn test_resolve_addr_in_same_space_supports_wrapped_base_origin_and_multi_byte_scope_end() {
        let mut state = AppState::new();
        // 16 bytes @ $FFF0: [0..4) NonAddressable header, [4..16) Base Space ($FFF4..$FFFF, wraps past $FFFF at len=16 -> $FFF4..=$FFFF, or test len=24 -> $FFF0 + 16 = $0000..$0007).
        let mut raw = vec![0x00; 4];
        // Base Space at offset 4 ($FFF4): 16 NOPs at offsets 4..20 ($FFF4..=$0003), then JMP $0000 (20..=22) and RTS (23)
        raw.extend_from_slice(&[0xEA; 16]);
        // Wait: 16 bytes at offset 4..20: offset 4=$FFF4 .. offset 15=$FFFF, offset 16=$0000 .. offset 19=$0003.
        raw.extend_from_slice(&[0x4C, 0x00, 0x00, 0x60]);
        state.load_binary(Addr(0xFFF0), raw).expect("load wrapped");
        state.block_types = vec![BlockType::Code; 24];
        state
            .create_add_region_command(AddressRegion {
                id: RegionId(1),
                file_start: 0,
                file_end: 4,
                kind: RegionKind::NonAddressable,
                name: None,
                pre_label: None,
                disallow_inward: false,
                disallow_outward: false,
            })
            .expect("add NA")
            .apply(&mut state);

        // Wrapped Base Space $0002 corresponds to offset 18 inside [4..24).
        let off = state
            .resolve_addr_in_same_space(4, Addr(0x0002))
            .expect("wrapped Base Space address must resolve");
        assert_eq!(off, 18);

        // Scope ending inside the 3-byte `JMP $0000` instruction at offsets 20..=22.
        state
            .create_add_scope_command(16, 22)
            .expect("add scope ending on multi-byte instruction")
            .command
            .apply(&mut state);
        state.disassemble();

        let jmp_idx = state
            .disassembly
            .iter()
            .position(|l| l.file_offset == Some(20))
            .expect("JMP line at offset 20");
        assert_eq!(state.scope_for_disassembly_index(jmp_idx), Some(16));
    }

    #[test]
    fn test_wrapped_physical_pre_label_rejected_by_find_active_and_location_to_addr() {
        let mut state = AppState::new();
        state
            .load_binary(Addr(0xFFF0), vec![0xEA; 20])
            .expect("load wrapped binary");
        state
            .create_add_region_command(AddressRegion {
                id: RegionId(1),
                file_start: 16,
                file_end: 20,
                kind: RegionKind::Relocated {
                    runtime_origin: Addr(0x0334),
                },
                name: None,
                pre_label: Some("wrapped_pre".to_string()),
                disallow_inward: false,
                disallow_outward: false,
            })
            .expect("add wrapped region")
            .apply(&mut state);

        assert!(
            state.find_active_pre_label_region(Addr(0x0000)).is_none(),
            "find_active_pre_label_region must ignore wrapped physical region start"
        );
        assert_eq!(
            state.location_to_addr(Location::PreLabel(RegionId(1))),
            None,
            "location_to_addr(PreLabel) must return None when physical start wraps >= 0x10000"
        );
    }

    #[test]
    fn test_convert_relocated_to_non_addressable_prunes_pre_label_and_undo_restores() {
        let mut state = AppState::new();
        // 0..3 ($0801): JMP $0805 (references physical start of R1)
        // 3    ($0804): RTS
        // 4..6 (R1, relocated @ $0334, physical start $0805): RTS, NOP
        state
            .load_binary(Addr(0x0801), vec![0x4C, 0x05, 0x08, 0x60, 0x60, 0xEA])
            .expect("load binary");
        state.settings.auto_analyze = true;
        state.block_types = vec![BlockType::Code; state.raw_data.len()];

        let add_cmd = state
            .create_add_region_command(AddressRegion {
                id: RegionId(1),
                file_start: 4,
                file_end: 6,
                kind: RegionKind::Relocated {
                    runtime_origin: Addr(0x0334),
                },
                name: Some("reloc".to_string()),
                pre_label: None,
                disallow_inward: false,
                disallow_outward: false,
            })
            .expect("create add region command");
        state.apply_command_with_analysis(add_cmd);

        let sym = SymbolicOffset {
            base: SymbolicOffsetBase::PreLabel(RegionId(1)),
            offset: 1,
            radix: OffsetRadix::Decimal,
        };
        state.annotations.update(Location::Offset(0), |e| {
            e.operand_offset = Some(sym);
        });

        assert!(
            state.labels.contains_key(&Location::PreLabel(RegionId(1))),
            "auto pre-label must be populated before NonAddressable conversion"
        );
        assert!(
            state
                .cross_refs
                .contains_key(&Location::PreLabel(RegionId(1))),
            "PreLabel cross_refs must be populated before NonAddressable conversion"
        );

        let update_cmd = state
            .create_update_region_command(AddressRegion {
                id: RegionId(1),
                file_start: 4,
                file_end: 6,
                kind: RegionKind::NonAddressable,
                name: Some("pad".to_string()),
                pre_label: None,
                disallow_inward: false,
                disallow_outward: false,
            })
            .expect("create update region command");
        state.apply_command_with_analysis(update_cmd);

        assert!(
            !state.labels.contains_key(&Location::PreLabel(RegionId(1))),
            "converting Relocated -> NonAddressable must prune labels[PreLabel(R1)]"
        );
        assert!(
            !state
                .cross_refs
                .contains_key(&Location::PreLabel(RegionId(1))),
            "converting Relocated -> NonAddressable must prune cross_refs[PreLabel(R1)]"
        );
        assert!(
            state
                .annotations
                .get(Location::Offset(0))
                .and_then(|e| e.operand_offset.as_ref())
                .is_none(),
            "converting Relocated -> NonAddressable must prune SymbolicOffset targeting PreLabel(R1)"
        );

        state.undo_last_command();

        assert!(
            state.labels.contains_key(&Location::PreLabel(RegionId(1))),
            "Undo of NonAddressable conversion must restore labels[PreLabel(R1)]"
        );
        assert!(
            state
                .cross_refs
                .contains_key(&Location::PreLabel(RegionId(1))),
            "Undo of NonAddressable conversion must restore cross_refs[PreLabel(R1)]"
        );
        assert_eq!(
            state
                .annotations
                .get(Location::Offset(0))
                .and_then(|e| e.operand_offset.as_ref()),
            Some(&sym),
            "Undo of NonAddressable conversion must restore SymbolicOffset targeting PreLabel(R1)"
        );
    }

    #[test]
    fn test_is_dirty_tracks_document_settings_and_mark_clean() {
        let mut state = AppState::new();
        assert!(!state.is_dirty(), "fresh AppState should start clean");

        state.settings.assembler = Assembler::Acme;
        assert!(state.is_dirty(), "changing assembler must mark state dirty");

        state.settings.assembler = Assembler::Tass64;
        assert!(
            !state.is_dirty(),
            "reverting assembler must restore clean state"
        );

        state.settings.description = "Demo part 1".to_string();
        assert!(
            state.is_dirty(),
            "editing description must mark state dirty"
        );

        state.mark_clean();
        assert!(
            !state.is_dirty(),
            "mark_clean must accept current settings as clean"
        );

        state.settings.bytes_per_line = 16;
        assert!(
            state.is_dirty(),
            "changing bytes_per_line after save must mark state dirty"
        );
    }

    #[test]
    fn test_apply_block_command_respects_auto_analyze_false() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        // JMP $1005, NOP, NOP, NOP
        state.raw_data = vec![0x4C, 0x05, 0x10, 0xEA, 0xEA, 0xEA];
        state.block_types = vec![BlockType::Code; 6];
        state.settings.auto_analyze = false;
        state.labels.clear();
        state.cross_refs.clear();

        let cmd = Command::SetBlockType {
            range: 3..4,
            new_type: BlockType::DataByte,
            old_types: vec![BlockType::Code],
        };
        state.apply_block_command_with_analysis(cmd);
        assert!(
            state.labels.is_empty(),
            "auto_analyze = false must not generate auto-labels on apply"
        );
        assert!(
            state.cross_refs.is_empty(),
            "auto_analyze = false must not generate xrefs on apply"
        );

        state.undo_last_command();
        assert_eq!(state.block_types[3], BlockType::Code);
        assert!(
            state.labels.is_empty() && state.cross_refs.is_empty(),
            "auto_analyze = false must not generate auto-labels or xrefs on undo"
        );

        state.redo_last_command();
        assert_eq!(state.block_types[3], BlockType::DataByte);
        assert!(
            state.labels.is_empty() && state.cross_refs.is_empty(),
            "auto_analyze = false must not generate auto-labels or xrefs on redo"
        );
    }

    #[test]
    fn test_push_command_eviction_keeps_is_dirty_accurate() {
        let mut state = AppState::new();
        state.undo_stack = UndoStack::with_max_depth(3);
        let cmd = |offset: usize| Command::ToggleSplitter {
            location: Location::Offset(offset),
        };

        // Push 1 command and save -> last_saved_pointer = 1.
        let c0 = cmd(0);
        c0.apply(&mut state);
        state.push_command(c0);
        state.mark_clean();
        assert!(!state.is_dirty());

        // Push 2 more -> depth 3, last_saved_pointer still 1.
        for off in [1, 2] {
            let c = cmd(off);
            c.apply(&mut state);
            state.push_command(c);
        }
        assert!(state.is_dirty());
        assert_eq!(state.last_saved_pointer, 1);

        // Push 4th -> 1 evicted, last_saved_pointer shifts from 1 to 0.
        let c3 = cmd(3);
        c3.apply(&mut state);
        state.push_command(c3);
        assert_eq!(state.last_saved_pointer, 0);
        assert!(state.is_dirty());

        // Push 5th -> 1 evicted, last_saved_pointer shifts past 0 -> usize::MAX.
        let c4 = cmd(4);
        c4.apply(&mut state);
        state.push_command(c4);
        assert_eq!(state.last_saved_pointer, usize::MAX);
        assert!(state.is_dirty());

        // Undoing all remaining commands still reports dirty because saved state was evicted.
        while state.undo_stack.can_undo() {
            state.undo_last_command();
        }
        assert!(
            state.is_dirty(),
            "is_dirty() must stay true after saved state is evicted past 0"
        );
    }

    #[test]
    fn test_flow_disassemble_from_offset_analyzes_once_and_zero_on_undo_redo() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        // $1000: JSR $1006, RTS; $1004-$1005: $00 $00 (data gap); $1006: NOP, RTS
        state.raw_data = vec![0x20, 0x06, 0x10, 0x60, 0x00, 0x00, 0xEA, 0x60];
        state.block_types = vec![BlockType::Undefined; 8];
        state.settings.auto_analyze = true;

        AppState::reset_analysis_pass_count();
        let applied = state.flow_disassemble_from_offset(0);
        assert!(
            applied >= 2,
            "disjoint code ranges ($1000..$1004 and $1006..$1008) should apply >= 2 ranges, got {applied}"
        );
        assert_eq!(
            AppState::analysis_pass_count(),
            1,
            "flow_disassemble_from_offset must run analyzer::analyze at most once"
        );
        assert!(
            state.labels.contains_key(&Location::Offset(6)),
            "JSR $1006 must produce label at $1006"
        );

        AppState::reset_analysis_pass_count();
        state.undo_last_command();
        assert_eq!(
            AppState::analysis_pass_count(),
            0,
            "undoing batched flow disassembly must run 0 analysis passes"
        );
        assert!(
            state
                .block_types
                .iter()
                .all(|&bt| bt == BlockType::Undefined),
            "undo must restore all blocks to Undefined"
        );
        assert!(
            !state.labels.contains_key(&Location::Offset(6)),
            "undo must restore pre-disassembly labels"
        );

        AppState::reset_analysis_pass_count();
        state.redo_last_command();
        assert_eq!(
            AppState::analysis_pass_count(),
            0,
            "redoing batched flow disassembly must run 0 analysis passes"
        );
        assert_eq!(state.block_types[0], BlockType::Code);
        assert_eq!(state.block_types[6], BlockType::Code);
        assert!(
            state.labels.contains_key(&Location::Offset(6)),
            "redo must restore auto-generated label at $1006"
        );
    }
}
