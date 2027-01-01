//! Central, UI-agnostic application state and core reverse-engineering domain model.
//!
//! This module defines [`AppState`], [`BlockItem`], and [`FileInfo`]. Both the TUI and MCP
//! server share [`AppState`] methods for operand extraction, [`SymbolicOffset`] parsing and
//! suggestion, label checking, and [`Command::Batch`] undo history.

use super::address_map::{
    AddressMap, AddressRegion, ExternalSpace, Location, RegionKind, ResolutionTarget, TargetSpace,
};
use super::annotations::AnnotationManager;
use super::project::Label;
use super::settings::DocumentSettings;
pub use super::symbolic_offsets::{SymbolicOffsetSubmission, validate_symbolic_offset_submission};
use super::types::{
    Addr, AssetReload, BlockType, CachedArrow, CommentKind, EnumDefinition, ImmediateFormat,
    LabelKind, LabelLocality, LabelType, Reanalysis, SymbolicOffset, TargetMachine, XRef,
};
use crate::analyzer;
use crate::assets::{self, KERNAL_FEATURE_ID};
use crate::commands::{Command, UndoStack};
use crate::config::SystemConfig;
use crate::cpu::{self, AddressingMode};
use crate::disassembler::formatter::Formatter;
use crate::disassembler::{Disassembler, DisassemblyLine, DisassemblyLineKind};
use crate::navigation;
use crate::parser::basic::{BasicDialect, DecodedBasicProgram, decode_basic_program};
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
    /// Snapshot of [`Self::origin`] recorded at the last project save or load, used by [`AppState::is_dirty`].
    last_saved_origin: Addr,
    /// Snapshot of [`Self::import_profile`] recorded at the last project save or load, used by [`AppState::is_dirty`].
    last_saved_import_profile: ImportProfile,
    /// Snapshot of [`Self::entry_point`] recorded at the last project save or load, used by [`AppState::is_dirty`].
    last_saved_entry_point: Option<Addr>,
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

/// Requested scoped zero-page variable alias update when editing an existing lexical scope.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ScopeVarsUpdate {
    /// Leave existing scoped zero-page variable aliases unchanged.
    #[default]
    Unchanged,
    /// Replace scoped zero-page variable aliases with the given map (empty clears all).
    Set(BTreeMap<Addr, String>),
}

/// Returns `true` when `ident` is a valid assembler identifier (`[A-Za-z_][A-Za-z0-9_]*`).
#[must_use]
pub(crate) fn is_valid_assembler_ident(ident: &str) -> bool {
    let mut chars = ident.chars();
    chars
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Returns `true` when `ident` is valid as a scoped zero-page variable alias.
///
/// In addition to [`is_valid_assembler_ident`], rejects 6502 register names (`a`, `x`, `y`)
/// so instructions like `ASL $FB` cannot be misassembled as accumulator `ASL A`.
#[must_use]
pub(crate) fn is_valid_scope_var_name(ident: &str) -> bool {
    is_valid_assembler_ident(ident)
        && !matches!(ident.to_ascii_lowercase().as_str(), "a" | "x" | "y")
}

/// Parses a comma- or semicolon-separated list of scoped zero-page variable aliases
/// (for example, `"$FB=src_ptr, $FD=dst_ptr"`).
///
/// Accepts `$XX`, `0xXX`, or bare hexadecimal zero-page addresses (`$00..=$FF`).
///
/// # Examples
///
/// ```
/// use regenerator2000_core::state::{Addr, parse_scope_vars_input};
///
/// let vars = parse_scope_vars_input("$FB=src_ptr, $FD=dst_ptr").expect("valid ZP vars");
/// assert_eq!(vars.get(&Addr(0x00FB)).map(String::as_str), Some("src_ptr"));
/// assert_eq!(vars.get(&Addr(0x00FD)).map(String::as_str), Some("dst_ptr"));
/// ```
///
/// # Errors
///
/// Returns an error message when any entry is malformed, specifies an address above `$FF`,
/// uses an invalid or reserved register identifier, or repeats an address or alias name.
pub fn parse_scope_vars_input(input: &str) -> Result<BTreeMap<Addr, String>, String> {
    let mut vars = BTreeMap::new();
    let mut seen_names: HashSet<String> = HashSet::new();

    for raw_item in input.split([',', ';']) {
        let item = raw_item.trim();
        if item.is_empty() {
            continue;
        }
        let Some((raw_addr, raw_name)) = item.split_once('=') else {
            return Err(format!(
                "Invalid variable entry '{item}' (expected format like $FB=src_ptr)"
            ));
        };
        if raw_name.contains('=') {
            return Err(format!(
                "Invalid variable entry '{item}' (multiple '=' signs)"
            ));
        }

        let addr_str = raw_addr.trim();
        let hex = addr_str
            .strip_prefix('$')
            .or_else(|| addr_str.strip_prefix("0x"))
            .or_else(|| addr_str.strip_prefix("0X"))
            .unwrap_or(addr_str);
        if hex.is_empty() || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(format!(
                "Invalid zero-page address '{addr_str}' (expected hex $00-$FF)"
            ));
        }
        let value = u16::from_str_radix(hex, 16).map_err(|_| {
            format!("Invalid zero-page address '{addr_str}' (expected hex $00-$FF)")
        })?;
        if value > 0x00FF {
            return Err(format!(
                "Scoped variable address ${value:04X} must be in zero page ($00-$FF)"
            ));
        }

        let name = raw_name.trim();
        if !is_valid_scope_var_name(name) {
            return Err(format!(
                "Invalid variable name '{name}' (must be a valid identifier and not a 6502 register 'a'/'x'/'y')"
            ));
        }

        let addr = Addr(value);
        if vars.contains_key(&addr) {
            return Err(format!(
                "Duplicate zero-page address ${value:02X} in scope variables"
            ));
        }
        let lower = name.to_ascii_lowercase();
        if !seen_names.insert(lower) {
            return Err(format!(
                "Duplicate variable name '{name}' in scope variables"
            ));
        }

        vars.insert(addr, name.to_string());
    }

    Ok(vars)
}

/// Formats scoped zero-page variable aliases canonically as `"$FB=src_ptr, $FD=dst_ptr"`.
#[must_use]
pub fn format_scope_vars(vars: &BTreeMap<Addr, String>) -> String {
    vars.iter()
        .map(|(addr, name)| format!("${:02X}={name}", addr.0))
        .collect::<Vec<_>>()
        .join(", ")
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

/// Undoable command and decoded metadata returned by [`AppState::create_decode_basic_command`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use]
pub struct DecodeBasicCommand {
    /// Atomic undoable command marking BASIC pointers, line numbers, token bytes, side comments,
    /// and any newly discovered `SYS` machine-code target.
    pub command: Command,
    /// Decoded Commodore BASIC program details.
    pub program: DecodedBasicProgram,
    /// Machine-code entry point automatically marked as [`BlockType::Code`], if any.
    pub disassembled_sys: Option<Addr>,
}

/// Undoable command and resolved runtime start address returned by [`AppState::create_remove_scope_command`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use]
pub struct RemoveScopeCommand {
    /// Undoable [`Command::RemoveScope`] removing the enclosing lexical scope.
    pub command: Command,
    /// Resolved runtime start [`Addr`] of the removed scope.
    pub start_addr: Addr,
    /// Resolved runtime end [`Addr`] of the removed scope.
    pub end_addr: Addr,
}

/// Origin tier of an enum definition returned by [`AppState::list_enums`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnumSource {
    /// Project-local enum stored in `.regen2000proj` (mutable).
    Project,
    /// User-global enum loaded from the user configuration directory (read-only via MCP).
    Global,
    /// Built-in enum embedded in `regenerator2000-core` (read-only).
    Builtin,
}

impl EnumSource {
    /// Returns the canonical lowercase source label (`"project"`, `"global"`, or `"builtin"`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::Global => "global",
            Self::Builtin => "builtin",
        }
    }

    /// Returns `true` when enums from this source can be updated or deleted in the active project.
    #[must_use]
    pub const fn is_mutable(self) -> bool {
        matches!(self, Self::Project)
    }
}

/// Catalog entry returned by [`AppState::list_enums`] with effective precedence resolved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EnumCatalogEntry<'app> {
    /// Unique enum identifier.
    pub name: &'app str,
    /// Effective source tier (`Project > Global > Builtin`).
    pub source: EnumSource,
    /// Enum definition from the winning source tier.
    pub definition: &'app EnumDefinition,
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
            last_saved_origin: Addr::ZERO,
            last_saved_import_profile: ImportProfile::Standard,
            last_saved_entry_point: None,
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

    /// Validates scoped zero-page variable aliases for a lexical scope spanning `start..=end`.
    ///
    /// Rejects addresses above `$00FF`, invalid or reserved register identifier names, duplicate
    /// names within the scope, and collisions with any local label inside `start..=end` (including
    /// `64tass` `_`-prefixed local forms) or any outer global/external/system label, region
    /// `pre_label`, or enum name that would otherwise be shadowed inside the lexical block.
    ///
    /// # Errors
    ///
    /// Returns a descriptive error string when validation fails.
    pub fn validate_scope_vars(
        &self,
        start: usize,
        end: usize,
        start_label_override: Option<Option<&str>>,
        vars: &BTreeMap<Addr, String>,
    ) -> Result<BTreeMap<Addr, String>, String> {
        let mut normalized = BTreeMap::new();
        let mut seen_names: HashSet<String> = HashSet::new();

        for (&addr, raw_name) in vars {
            if addr.0 > 0x00FF {
                return Err(format!(
                    "Scoped variable address ${:04X} must be in zero page ($00-$FF)",
                    addr.0
                ));
            }
            let name = raw_name.trim();
            if !is_valid_scope_var_name(name) {
                return Err(format!(
                    "Invalid variable name '{raw_name}' (must be a valid identifier and not a 6502 register 'a'/'x'/'y')"
                ));
            }
            let lower = name.to_ascii_lowercase();
            if !seen_names.insert(lower) {
                return Err(format!(
                    "Duplicate variable name '{name}' in scope variables"
                ));
            }

            // Check collision with explicit start-label override first.
            if let Some(Some(override_name)) = start_label_override {
                let trimmed_override = override_name.trim();
                if !trimmed_override.is_empty() && trimmed_override.eq_ignore_ascii_case(name) {
                    return Err(format!(
                        "Variable '{name}' collides with scope label '{trimmed_override}'"
                    ));
                }
            }

            // Check collisions against all global/external/system/auto labels anywhere in the
            // document (which a lexical equate would silently shadow), plus local labels inside
            // `start..=end` (including 64tass's `_`-prefixed emission).
            for (&loc, lbls) in &self.labels {
                if loc == Location::Offset(start) && start_label_override.is_some() {
                    continue;
                }
                let in_scope = matches!(loc, Location::Offset(off) if (start..=end).contains(&off));
                for l in lbls {
                    let is_local = l.label_type == LabelType::LocalUserDefined;
                    if is_local && !in_scope {
                        continue;
                    }
                    let collides = l.name.eq_ignore_ascii_case(name)
                        || (is_local
                            && name
                                .strip_prefix('_')
                                .is_some_and(|stripped| stripped.eq_ignore_ascii_case(&l.name)));
                    if collides {
                        return Err(format!(
                            "Variable '{name}' collides with label '{}'",
                            l.name
                        ));
                    }
                }
            }

            // Check collisions against predefined system labels (e.g. `CHROUT`, `IRQ`).
            for lbls in self.system_labels.values() {
                if let Some(conflict) = lbls.iter().find(|l| l.name.eq_ignore_ascii_case(name)) {
                    return Err(format!(
                        "Variable '{name}' collides with system label '{}'",
                        conflict.name
                    ));
                }
            }

            // Check collisions against region `pre_label`s.
            for region in self.address_map.regions() {
                if let Some(pre) = self.effective_pre_label(region.id)
                    && pre.eq_ignore_ascii_case(name)
                {
                    return Err(format!(
                        "Variable '{name}' collides with region pre-label '{pre}'"
                    ));
                }
            }

            // Check collisions against enum names.
            if let Some(enum_name) = self.enums.keys().find(|k| k.eq_ignore_ascii_case(name)) {
                return Err(format!(
                    "Variable '{name}' collides with enum '{enum_name}'"
                ));
            }

            normalized.insert(addr, name.to_string());
        }

        Ok(normalized)
    }

    /// Validates and builds an undoable command creating a lexical scope covering `start_off..=end_off`
    /// with no initial zero-page variable aliases.
    ///
    /// # Errors
    ///
    /// Returns an error string when the range is invalid, overlaps an existing scope, crosses a
    /// region boundary, or fails label validation.
    pub fn create_add_scope_command(
        &self,
        start_off: usize,
        end_off: usize,
    ) -> Result<AddScopeCommand, String> {
        self.create_add_scope_command_with_vars(start_off, end_off, &BTreeMap::new())
    }

    /// Validates and builds an undoable command creating a lexical scope covering `start_off..=end_off`
    /// with optional scoped zero-page variable aliases (`vars`).
    ///
    /// # Errors
    ///
    /// Returns an error string when the range is invalid, overlaps an existing scope, crosses a
    /// region boundary, or fails label or variable validation.
    pub fn create_add_scope_command_with_vars(
        &self,
        start_off: usize,
        end_off: usize,
        vars: &BTreeMap<Addr, String>,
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
        let generated_default = if has_label {
            None
        } else {
            Some(self.default_scope_label_name(start_off, start_addr))
        };
        let validated_vars = self.validate_scope_vars(
            start_off,
            end_off,
            generated_default.as_deref().map(Some),
            vars,
        )?;

        if let Some(default_name) = generated_default {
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
        if !validated_vars.is_empty() {
            commands.push(Command::SetScopeVars {
                start: start_off,
                new_vars: validated_vars,
                old_vars: BTreeMap::new(),
            });
        }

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

    /// Validates and builds an atomic undoable command updating the bounds, start label, and/or
    /// scoped zero-page variable aliases of the lexical scope currently starting at `old_start`.
    ///
    /// # Errors
    ///
    /// Returns an error string when `old_start` is not an active scope, the new offset range is
    /// inverted or out of bounds, the new span crosses an [`AddressRegion`] boundary or enters a
    /// `NonAddressable` region, overlaps another scope, or fails label or variable validation.
    pub fn create_update_scope_command(
        &self,
        old_start: usize,
        new_start: usize,
        new_end: usize,
        label_update: &ScopeLabelUpdate,
        vars_update: &ScopeVarsUpdate,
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

        let new_start_loc = Location::Offset(new_start);
        let start_label_override_owned: Option<Option<String>> = match label_update {
            ScopeLabelUpdate::Unchanged => {
                if new_start != old_start
                    && self.labels.get(&new_start_loc).is_none_or(Vec::is_empty)
                {
                    Some(Some(self.default_scope_label_name(new_start, start_addr)))
                } else {
                    None
                }
            }
            ScopeLabelUpdate::Set(opt) => Some(
                opt.as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string),
            ),
        };
        let start_label_override = start_label_override_owned
            .as_ref()
            .map(|opt| opt.as_deref());

        let old_vars = self
            .annotations
            .scope_vars(old_start)
            .cloned()
            .unwrap_or_default();
        let target_vars = match vars_update {
            ScopeVarsUpdate::Unchanged => {
                if old_vars.is_empty() {
                    BTreeMap::new()
                } else {
                    self.validate_scope_vars(new_start, new_end, start_label_override, &old_vars)?
                }
            }
            ScopeVarsUpdate::Set(vars) => {
                self.validate_scope_vars(new_start, new_end, start_label_override, vars)?
            }
        };

        let mut commands = Vec::new();
        if new_start == old_start {
            if new_end != old_end {
                commands.push(Command::AddScope {
                    start: old_start,
                    end: new_end,
                    old_end: Some(old_end),
                });
            }
            if target_vars != old_vars {
                commands.push(Command::SetScopeVars {
                    start: old_start,
                    new_vars: target_vars,
                    old_vars,
                });
            }
        } else {
            if !old_vars.is_empty() {
                commands.push(Command::SetScopeVars {
                    start: old_start,
                    new_vars: BTreeMap::new(),
                    old_vars,
                });
            }
            commands.push(Command::RemoveScope {
                start: old_start,
                old_end,
            });
            commands.push(Command::AddScope {
                start: new_start,
                end: new_end,
                old_end: None,
            });
            if !target_vars.is_empty() {
                commands.push(Command::SetScopeVars {
                    start: new_start,
                    new_vars: target_vars,
                    old_vars: BTreeMap::new(),
                });
            }
        }

        match label_update {
            ScopeLabelUpdate::Unchanged => {
                if new_start != old_start
                    && self.labels.get(&new_start_loc).is_none_or(Vec::is_empty)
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

    /// Scans [`BlockType::Code`] instructions inside the inclusive byte offset range
    /// `start_off..=end_off` and returns all referenced zero-page addresses (`$00..=$FF`)
    /// in ascending order without duplicates.
    ///
    /// Covers both 2-byte zero-page addressing modes (`ZeroPage`, `ZeroPageX`, `ZeroPageY`,
    /// `IndirectX`, `IndirectY`) and 3-byte absolute/indirect instructions whose 16-bit
    /// operand targets `$0000..=$00FF`.
    #[must_use]
    pub fn referenced_zp_addrs_in_range(&self, start_off: usize, end_off: usize) -> Vec<Addr> {
        if self.raw_data.is_empty() || start_off > end_off || start_off >= self.raw_data.len() {
            return Vec::new();
        }
        let end_off = end_off.min(self.raw_data.len() - 1);
        let opcodes = cpu::opcodes();
        let mut addrs = BTreeSet::new();
        let mut off = start_off;

        while off <= end_off {
            if self.block_types.get(off) != Some(&BlockType::Code) {
                off += 1;
                continue;
            }
            let Some(op) = opcodes[usize::from(self.raw_data[off])].as_ref() else {
                off += 1;
                continue;
            };
            if op.illegal && !self.settings.use_illegal_opcodes {
                off += 1;
                continue;
            }
            let size = usize::from(op.size);
            let instr_end = off + size;
            let instr_intact = size >= 1
                && instr_end <= self.raw_data.len()
                && (off + 1..instr_end).all(|i| {
                    self.block_types.get(i) == Some(&BlockType::Code)
                        && !self.splitters.contains(&Location::Offset(i))
                });
            if !instr_intact {
                off += 1;
                continue;
            }

            if op.mode.is_zero_page() && size == 2 {
                addrs.insert(Addr(u16::from(self.raw_data[off + 1])));
            } else if matches!(
                op.mode,
                AddressingMode::Absolute
                    | AddressingMode::AbsoluteX
                    | AddressingMode::AbsoluteY
                    | AddressingMode::Indirect
            ) && size == 3
            {
                let target = u16::from_le_bytes([self.raw_data[off + 1], self.raw_data[off + 2]]);
                if target <= 0x00FF {
                    addrs.insert(Addr(target));
                }
            }
            off = instr_end;
        }

        addrs.into_iter().collect()
    }

    /// Validates and builds an undoable command removing the lexical scope containing `offset`.
    ///
    /// Preserves any existing label at the scope's start offset, matching TUI removal semantics,
    /// and preserves any scoped zero-page variable aliases across undo/redo.
    ///
    /// # Errors
    ///
    /// Returns an error string when `offset` is not inside any active lexical scope.
    pub fn create_remove_scope_command(&self, offset: usize) -> Result<RemoveScopeCommand, String> {
        let Some(span) = self.enclosing_scope_for_offset(offset) else {
            return Err(format!("No scope contains byte offset +${offset:04X}"));
        };
        let start_addr = self
            .address_map
            .offset_to_addr(span.start)
            .unwrap_or_else(|| self.address_map.physical_addr(span.start));
        let end_addr = self
            .address_map
            .offset_to_addr(span.end)
            .unwrap_or_else(|| self.address_map.physical_addr(span.end));
        let old_vars = self
            .annotations
            .scope_vars(span.start)
            .cloned()
            .unwrap_or_default();
        let command = if old_vars.is_empty() {
            Command::RemoveScope {
                start: span.start,
                old_end: span.end,
            }
        } else {
            Command::Batch(vec![
                Command::SetScopeVars {
                    start: span.start,
                    new_vars: BTreeMap::new(),
                    old_vars,
                },
                Command::RemoveScope {
                    start: span.start,
                    old_end: span.end,
                },
            ])
        };
        Ok(RemoveScopeCommand {
            command,
            start_addr,
            end_addr,
        })
    }

    /// Builds the block-type and side-comment [`Command`]s for a decoded [`DecodedBasicProgram`]
    /// (next-line pointers as [`BlockType::Address`], line numbers as [`BlockType::DataWord`],
    /// bodies as [`BlockType::DataByte`], detokenized line comments, and optional `$0000`
    /// terminator).
    #[must_use]
    pub(crate) fn build_basic_program_commands(
        &self,
        program: &DecodedBasicProgram,
    ) -> Vec<Command> {
        let mut commands = Vec::new();

        for line in &program.lines {
            let ptr_range = line.offset..line.offset + 2;
            commands.push(Command::SetBlockType {
                old_types: self.block_types[ptr_range.clone()].to_vec(),
                range: ptr_range,
                new_type: BlockType::Address,
            });
            let num_range = line.offset + 2..line.offset + 4;
            commands.push(Command::SetBlockType {
                old_types: self.block_types[num_range.clone()].to_vec(),
                range: num_range,
                new_type: BlockType::DataWord,
            });
            let body_range = line.offset + 4..line.end_offset;
            if !body_range.is_empty() {
                commands.push(Command::SetBlockType {
                    old_types: self.block_types[body_range.clone()].to_vec(),
                    range: body_range,
                    new_type: BlockType::DataByte,
                });
            }
            let loc = Location::Offset(line.offset);
            let old_comment = self
                .annotations
                .get(loc)
                .and_then(|e| e.user_side_comment.clone());
            commands.push(Command::SetUserSideComment {
                location: loc,
                new_comment: Some(line.text.clone()),
                old_comment,
            });
        }

        if let Some(term_off) = program.terminator_offset {
            let term_range = term_off..term_off + 2;
            commands.push(Command::SetBlockType {
                old_types: self.block_types[term_range.clone()].to_vec(),
                range: term_range,
                new_type: BlockType::DataWord,
            });
            let loc = Location::Offset(term_off);
            let old_comment = self
                .annotations
                .get(loc)
                .and_then(|e| e.user_side_comment.clone());
            if old_comment.is_none() {
                commands.push(Command::SetUserSideComment {
                    location: loc,
                    new_comment: Some("End of BASIC".to_string()),
                    old_comment: None,
                });
            }
        }

        commands
    }

    /// Decodes a tokenized Commodore BASIC program starting at `start_offset` (optionally bounded
    /// by exclusive `end_offset_limit`) and returns an atomic undoable [`DecodeBasicCommand`].
    ///
    /// For each decoded BASIC line:
    /// - Bytes `0..2` (next-line pointer) -> [`BlockType::Address`]
    /// - Bytes `2..4` (line number) -> [`BlockType::DataWord`]
    /// - Bytes `4..end` (tokens + `$00` EOL) -> [`BlockType::DataByte`]
    /// - Side comment at byte `0` -> detokenized BASIC line text (e.g., `"10 SYS 2061"`)
    ///
    /// Also marks any `$00 $00` end-of-BASIC terminator as [`BlockType::DataWord`], and runs
    /// flow disassembly on any unmarked in-binary `SYS` target addresses (without overwriting
    /// pre-existing classified blocks or the decoded BASIC span).
    ///
    /// # Errors
    ///
    /// Returns an error string when the active system does not support Commodore BASIC, when
    /// `start_offset` is out of bounds or non-addressable, or when no valid BASIC lines can be
    /// decoded.
    pub fn create_decode_basic_command(
        &self,
        start_offset: usize,
        end_offset_limit: Option<usize>,
    ) -> Result<DecodeBasicCommand, String> {
        let Some(dialect) = BasicDialect::for_system(&self.settings.system) else {
            return Err(format!(
                "{} does not use Commodore BASIC",
                self.settings.system
            ));
        };
        let data_len = self.raw_data.len().min(self.block_types.len());
        if start_offset >= data_len {
            return Err("BASIC start offset is out of bounds".to_string());
        }
        let Some(start_addr) = self.address_map.offset_to_addr(start_offset) else {
            return Err("Cannot decode BASIC inside a non-addressable region".to_string());
        };
        let span_end = self.address_map.span_end_at(start_offset, data_len);
        let limit = end_offset_limit.map_or(span_end, |lim| lim.min(span_end));

        let program =
            decode_basic_program(&self.raw_data, start_addr, start_offset, limit, dialect)?;
        let mut commands = self.build_basic_program_commands(&program);

        // Disassemble any unmarked in-binary `SYS` machine-code targets across all decoded lines
        // (skipping ROM targets outside the loaded binary, such as `$A7AE`, and preserving all
        // previously classified non-`Undefined` blocks and the decoded BASIC span itself).
        let mut disassembled_sys = None;
        let mut marked_offsets = vec![false; data_len];
        for line in &program.lines {
            for &sys_addr in &line.sys_targets {
                let ResolutionTarget::Location(Location::Offset(sys_off)) = self
                    .address_map
                    .resolve_target(Some(line.offset), sys_addr, None, data_len)
                else {
                    continue;
                };
                if (program.start_offset..program.end_offset).contains(&sys_off)
                    || self.block_types.get(sys_off) != Some(&BlockType::Undefined)
                    || marked_offsets[sys_off]
                {
                    continue;
                }
                let code_ranges = analyzer::flow_analyze_from_offset(self, sys_off);
                let mut added_code = false;
                for range in code_ranges {
                    let clamped_end = range.end.min(data_len);
                    let mut idx = range.start;
                    while idx < clamped_end {
                        let eligible = |off: usize| {
                            !(program.start_offset..program.end_offset).contains(&off)
                                && self.block_types[off] == BlockType::Undefined
                                && !marked_offsets[off]
                        };
                        while idx < clamped_end && !eligible(idx) {
                            idx += 1;
                        }
                        let sub_start = idx;
                        while idx < clamped_end && eligible(idx) {
                            idx += 1;
                        }
                        if sub_start < idx {
                            commands.push(Command::SetBlockType {
                                old_types: self.block_types[sub_start..idx].to_vec(),
                                range: sub_start..idx,
                                new_type: BlockType::Code,
                            });
                            marked_offsets[sub_start..idx].fill(true);
                            added_code = true;
                        }
                    }
                }
                if added_code && disassembled_sys.is_none() {
                    disassembled_sys = Some(sys_addr);
                }
            }
        }

        Ok(DecodeBasicCommand {
            command: Command::Batch(commands),
            program,
            disassembled_sys,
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
            .get(index + 1..)?
            .iter()
            .find(|row| !matches!(row.kind, DisassemblyLineKind::ScopeVariable(_)))
            .and_then(|next| next.file_offset)
            .filter(|offset| self.annotations.scopes().contains_key(offset))
    }

    /// Resolves the scope start offset if disassembly row `index` is a lexical scope header,
    /// scoped variable equate, footer, or boundary line (ignoring [`AddressRegion`] delimiters).
    #[must_use]
    pub fn scope_for_disassembly_index(&self, index: usize) -> Option<usize> {
        let line = self.disassembly.get(index)?;
        if matches!(line.kind, DisassemblyLineKind::ScopeVariable(_)) {
            return self
                .disassembly
                .get(index + 1..)?
                .iter()
                .find(|row| !matches!(row.kind, DisassemblyLineKind::ScopeVariable(_)))
                .and_then(|next| next.file_offset)
                .filter(|offset| self.annotations.scopes().contains_key(offset));
        }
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

    /// Returns `true` if `addr` lies outside the loaded Base Space range (`origin..origin + raw_data.len()`),
    /// capped to the 64 KiB 6502 address space (`0x10000`).
    #[must_use]
    pub fn is_external(&self, addr: Addr) -> bool {
        addr.offset_from(self.origin()) >= self.raw_data.len().min(0x10000)
    }

    /// Returns `true` if the project has unsaved modifications since the last save or load.
    #[must_use]
    pub fn is_dirty(&self) -> bool {
        self.undo_stack.pointer() != self.last_saved_pointer
            || self.settings != self.last_saved_settings
            || self.origin() != self.last_saved_origin
            || self.import_profile != self.last_saved_import_profile
            || self.entry_point != self.last_saved_entry_point
    }

    /// Marks the current document state and settings as clean at the current undo stack pointer.
    pub fn mark_clean(&mut self) {
        self.last_saved_pointer = self.undo_stack.pointer();
        self.last_saved_settings = self.settings.clone();
        self.last_saved_origin = self.origin();
        self.last_saved_import_profile = self.import_profile;
        self.last_saved_entry_point = self.entry_point;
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
        let end_addr = start_addr.wrapping_add(size.min(0x10000).saturating_sub(1) as u16);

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
                    basic::find_sys_address(
                        &mem,
                        usize::from(start_addr.0),
                        None,
                        Some(TargetMachine::from(&self.settings.system)),
                    )
                    .map(Addr)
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

        if !is_valid_assembler_ident(normalized) {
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
            Location::PreLabel(r.id) != location
                && self
                    .effective_pre_label(r.id)
                    .is_some_and(|pl| pl == normalized || pl == trimmed)
        });
        if exists_in_pre_labels {
            return Err(format!("Label '{normalized}' already exists"));
        }

        // Prevent post-creation user labels from colliding with scoped zero-page variable aliases.
        if locality.is_local() {
            if let Location::Offset(off) = location
                && let Some(span) = self.enclosing_scope_for_offset(off)
                && let Some(vars) = self.annotations.scope_vars(span.start)
                && let Some(conflict) = vars.values().find(|v| {
                    v.eq_ignore_ascii_case(normalized)
                        || v.strip_prefix('_')
                            .is_some_and(|stripped| stripped.eq_ignore_ascii_case(normalized))
                })
            {
                return Err(format!(
                    "Label '{normalized}' collides with scoped variable '{conflict}'"
                ));
            }
        } else {
            for &scope_start in self.annotations.scopes().keys() {
                if let Some(vars) = self.annotations.scope_vars(scope_start)
                    && let Some(conflict) =
                        vars.values().find(|v| v.eq_ignore_ascii_case(normalized))
                {
                    return Err(format!(
                        "Label '{normalized}' collides with scoped variable '{conflict}'"
                    ));
                }
            }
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
            .map_or(LabelType::UserDefined, |l| l.label_type);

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

    /// Returns all available enums sorted deterministically by name, applying the same
    /// `Project > Global > Builtin` precedence as [`Self::enum_definition`].
    #[must_use]
    pub fn list_enums(&self) -> Vec<EnumCatalogEntry<'_>> {
        let mut by_name: BTreeMap<&str, (EnumSource, &EnumDefinition)> = BTreeMap::new();
        for (name, def) in &self.builtin_enums {
            by_name.insert(name.as_str(), (EnumSource::Builtin, def));
        }
        for (name, def) in &self.user_global_enums {
            by_name.insert(name.as_str(), (EnumSource::Global, def));
        }
        for (name, def) in &self.enums {
            by_name.insert(name.as_str(), (EnumSource::Project, def));
        }
        by_name
            .into_iter()
            .map(|(name, (source, definition))| EnumCatalogEntry {
                name,
                source,
                definition,
            })
            .collect()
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

/// Result of running static analysis via [`AppState::perform_analysis`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnalysisOutcome {
    /// Undoable [`Command::SetAnalysisData`] recording the diff.
    pub command: Command,
    /// User-facing status summary string.
    pub status_message: String,
}

#[cfg(test)]
mod tests {
    use super::super::address_map::RegionId;
    use super::super::types::{Assembler, LabelType, System};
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

        let spec_count = registry::REGISTRY.len();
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
            .create_update_scope_command(
                0x04,
                0x04,
                0x08,
                &ScopeLabelUpdate::Unchanged,
                &ScopeVarsUpdate::Unchanged,
            )
            .expect("noop update");
        assert!(noop.command.is_none());
        assert_eq!(noop.start_addr, Addr(0x0804));
        assert_eq!(noop.end_addr, Addr(0x0808));

        // 2. End-only update preserves existing label at old_start.
        let end_only = state
            .create_update_scope_command(
                0x04,
                0x04,
                0x0A,
                &ScopeLabelUpdate::Unchanged,
                &ScopeVarsUpdate::Unchanged,
            )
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
                &ScopeVarsUpdate::Unchanged,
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
            .create_update_scope_command(
                0x04,
                0x03,
                0x08,
                &ScopeLabelUpdate::Unchanged,
                &ScopeVarsUpdate::Unchanged,
            )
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
            .create_update_scope_command(
                0x04,
                0x02,
                0x08,
                &ScopeLabelUpdate::Unchanged,
                &ScopeVarsUpdate::Unchanged,
            )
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
                .create_update_scope_command(
                    0x04,
                    0x09,
                    0x08,
                    &ScopeLabelUpdate::Unchanged,
                    &ScopeVarsUpdate::Unchanged,
                )
                .is_err_and(|e| e.contains("invalid"))
        );
        assert!(
            state
                .create_update_scope_command(
                    0x04,
                    0x04,
                    0x10,
                    &ScopeLabelUpdate::Unchanged,
                    &ScopeVarsUpdate::Unchanged,
                )
                .is_err_and(|e| e.contains("overlaps"))
        );
        assert!(
            state
                .create_update_scope_command(
                    0x04,
                    0x04,
                    0x22,
                    &ScopeLabelUpdate::Unchanged,
                    &ScopeVarsUpdate::Unchanged,
                )
                .is_err_and(|e| e.contains("Address Region boundaries"))
        );
        assert!(
            state
                .create_update_scope_command(
                    0x04,
                    0x04,
                    0x08,
                    &ScopeLabelUpdate::Set(Some("scope_0810".to_string())),
                    &ScopeVarsUpdate::Unchanged,
                )
                .is_err_and(|e| e.contains("already exists"))
        );
        assert!(
            state
                .create_update_scope_command(
                    0x04,
                    0x04,
                    0x08,
                    &ScopeLabelUpdate::Set(Some("1bad".to_string())),
                    &ScopeVarsUpdate::Unchanged,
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

    #[test]
    fn test_file_info_and_pre_label_set_label_sync() {
        use super::super::address_map::RegionId;

        // > 64 KiB binary must not truncate `end_addr` back to `start_addr`.
        let mut big = AppState::new();
        big.set_origin(Addr(0x0000));
        big.raw_data = vec![0xEA; 65537];
        let info = big.file_info();
        assert_eq!(info.start_addr, Addr(0x0000));
        assert_eq!(info.end_addr, Addr(0xFFFF));

        // Clearing a region PreLabel via SetLabel must clear `region.pre_label` and undo cleanly.
        let mut state = AppState::new();
        state
            .load_binary(Addr(0x0800), vec![0xEA; 16])
            .expect("load fixture");
        let add_cmd = state
            .create_add_region_command(AddressRegion {
                id: RegionId(1),
                file_start: 4,
                file_end: 12,
                kind: RegionKind::Relocated {
                    runtime_origin: Addr(0x0400),
                },
                name: None,
                pre_label: Some("orig_pre".to_string()),
                disallow_inward: false,
                disallow_outward: false,
            })
            .expect("add region");
        add_cmd.apply(&mut state);
        state.push_command(add_cmd);
        assert_eq!(
            state
                .address_map
                .region_by_id(RegionId(1))
                .and_then(|r| r.pre_label.as_deref()),
            Some("orig_pre")
        );

        // Updating PreLabel with the same name must not self-collide.
        let rename_cmd = state
            .create_set_user_label_command_at(
                Location::PreLabel(RegionId(1)),
                "orig_pre",
                LabelLocality::Global,
            )
            .expect("updating existing PreLabel with same name must not self-collide");
        rename_cmd.apply(&mut state);

        // Clearing via SetLabel clears both `labels` and `region.pre_label`, and undo restores both.
        let clear_cmd = state
            .create_set_user_label_command_at(
                Location::PreLabel(RegionId(1)),
                "",
                LabelLocality::Global,
            )
            .expect("clear PreLabel");
        clear_cmd.apply(&mut state);
        assert_eq!(
            state
                .address_map
                .region_by_id(RegionId(1))
                .and_then(|r| r.pre_label.as_deref()),
            None,
            "clearing PreLabel via SetLabel must clear AddressRegion::pre_label"
        );
        clear_cmd.undo(&mut state);
        assert_eq!(
            state
                .address_map
                .region_by_id(RegionId(1))
                .and_then(|r| r.pre_label.as_deref()),
            Some("orig_pre"),
            "undoing SetLabel clear must restore AddressRegion::pre_label"
        );
    }

    #[test]
    fn test_scope_vars_validation_shadowing_and_symbolic_offset_roundtrip() {
        use crate::state::{AddrSpan, OffsetAddressing};

        let mut state = AppState::new();
        // $1000: LDA $FB / LDA $FC / RTS / NOP / JSR $1006 / RTS
        state
            .load_binary(Addr(0x1000), vec![0xA5, 0xFB, 0xA5, 0xFC, 0x60, 0xEA, 0x60])
            .expect("load fixture");
        state.block_types.fill(BlockType::Code);
        state
            .create_set_user_label_command(Addr(0x1006), "outer_sub", LabelLocality::Global)
            .expect("add outer global label")
            .apply(&mut state);
        state
            .create_set_user_label_command(Addr(0x1002), "inner_loop", LabelLocality::Local)
            .expect("add inner local label")
            .apply(&mut state);
        state.enums.insert(
            "Colors".to_string(),
            EnumDefinition {
                name: "Colors".to_string(),
                description: None,
                variants: BTreeMap::from([(0, "BLACK".to_string())]),
                source_file: None,
            },
        );

        // 1. Register names (`a`, `x`, `y`), outer global labels, enums, and `_`-prefixed local
        //    labels must all be rejected by `validate_scope_vars`.
        for (bad_name, reason) in [
            ("a", "6502 register A"),
            ("X", "6502 register X"),
            ("outer_sub", "outer global label"),
            ("Colors", "enum name"),
            ("_inner_loop", "64tass local prefix collision"),
        ] {
            let vars = BTreeMap::from([(Addr(0x00FB), bad_name.to_string())]);
            assert!(
                state.validate_scope_vars(0, 4, None, &vars).is_err(),
                "must reject {reason} ('{bad_name}')"
            );
        }

        // 2. Valid scope var `$FB = src_ptr`, then adding a colliding global or local label later
        //    must be rejected.
        let vars = BTreeMap::from([(Addr(0x00FB), "src_ptr".to_string())]);
        let add = state
            .create_add_scope_command_with_vars(0, 4, &vars)
            .expect("create scope with src_ptr");
        add.command.apply(&mut state);

        assert!(
            state
                .create_set_user_label_command(Addr(0x1005), "src_ptr", LabelLocality::Global)
                .is_err(),
            "post-creation global label colliding with scope var must be rejected"
        );
        assert!(
            state
                .create_set_user_label_command(Addr(0x1004), "src_ptr", LabelLocality::Local)
                .is_err(),
            "post-creation local label inside scope colliding with scope var must be rejected"
        );

        // 3. Symbolic offset roundtrip: parsing `"src_ptr + 1"` inside the scope must resolve to `$FB + 1`.
        let parsed = state
            .parse_symbolic_offset_input(
                "src_ptr + 1",
                Addr(0x00FC),
                OffsetAddressing::ZeroPage,
                Some(AddrSpan {
                    start: Addr(0x1000),
                    end: Addr(0x1004),
                }),
            )
            .expect("parse symbolic offset referencing scoped ZP alias")
            .expect("non-empty symbolic offset");
        assert_eq!(parsed.base_addr(&state.address_map), Some(Addr(0x00FB)));
        assert_eq!(parsed.offset, 1);
    }

    #[test]
    fn test_decode_basic_preserves_classified_blocks_and_undoes_cleanly() {
        // 10 SYS 2061 ($080D), followed by `LDA #$00` (A9 00) falling through into a pre-marked
        // DataByte table at offset 14..16 (so flow_analyze walks 12..16).
        let mut data = vec![
            0x0B, 0x08, 0x0A, 0x00, 0x9E, b' ', b'2', b'0', b'6', b'1', 0x00, 0x00, 0x00,
        ];
        // Offset 13 = $080E? Wait: $0801 + 12 = $080D = 2061! Let's pad cleanly:
        // len(data) == 13 -> offset 13 is $080E; let's point SYS to 2062 ($080E).
        data[9] = b'2'; // "2062" -> $080E == offset 13
        data.extend_from_slice(&[0xA9, 0x00, 0xEA, 0x60]); // offset 13..17

        let mut state = AppState::new();
        state
            .load_binary(Addr(0x0801), data)
            .expect("load BASIC + fallthrough binary");
        state.block_types.fill(BlockType::Undefined);
        // Pre-classify offset 15..17 as DataByte (must NOT be overwritten by SYS flow-through).
        state.block_types[15] = BlockType::DataByte;
        state.block_types[16] = BlockType::DataByte;

        let decoded = state
            .create_decode_basic_command(0, None)
            .expect("decode BASIC");
        let cmd = decoded.command;
        cmd.apply(&mut state);

        assert_eq!(state.block_types[0..2], [BlockType::Address; 2]);
        assert_eq!(state.block_types[13..15], [BlockType::Code; 2]);
        assert_eq!(
            state.block_types[15..17],
            [BlockType::DataByte; 2],
            "SYS flow-through must not overwrite pre-classified DataByte blocks"
        );

        // Undo must restore every block type and comment cleanly.
        cmd.undo(&mut state);
        assert_eq!(state.block_types[0..15], [BlockType::Undefined; 15]);
        assert_eq!(state.block_types[15..17], [BlockType::DataByte; 2]);
        assert!(
            state
                .annotations
                .get(Location::Offset(0))
                .and_then(|e| e.user_side_comment.as_deref())
                .is_none()
        );
    }

    #[test]
    fn test_referenced_zp_addrs_in_range() {
        let mut state = AppState::new();
        let bytes = vec![
            0xB1, 0xFB, // 0..2: LDA ($FB),Y  -> $FB
            0x95, 0x20, // 2..4: STA $20,X    -> $20
            0xAD, 0xFD, 0x00, // 4..7: LDA $00FD    -> $FD (3-byte absolute targeting ZP)
            0xAD, 0x00, 0xD0, // 7..10: LDA $D000   -> ignored (> $FF)
            0xA9, 0x42, // 10..12: LDA #$42   -> ignored (immediate)
            0xA5, 0xFB, // 12..14: LDA $FB    -> deduplicated
            0xA5, 0x99, // 14..16: marked DataByte below -> ignored
            0x60, // 16: RTS
        ];
        state
            .load_binary(Addr(0x0800), bytes)
            .expect("load ZP scan fixture");
        state.block_types.fill(BlockType::Code);
        state.block_types[14] = BlockType::DataByte;
        state.block_types[15] = BlockType::DataByte;

        assert_eq!(
            state.referenced_zp_addrs_in_range(0, 16),
            vec![Addr(0x0020), Addr(0x00FB), Addr(0x00FD)]
        );
        assert!(state.referenced_zp_addrs_in_range(10, 11).is_empty());
        assert!(state.referenced_zp_addrs_in_range(5, 2).is_empty());
    }
}
