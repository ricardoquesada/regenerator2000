//! Project file (`.regen2000proj`) serialization, payload compression, and block run-length encoding.
//!
//! This module defines the on-disk [`ProjectState`] schema and gzip + Base64 binary payload helpers
//! ([`encode_raw_data_to_base64`] and [`decode_raw_data_from_base64`]).
//! It also converts between per-byte [`BlockType`] vectors and run-length encoded [`Block`] spans
//! ([`compress_block_types`] and [`expand_blocks`]).

use super::address_map::{AddressRegion, ExternalSpace, Location};
use super::annotations::{AddressEntry, AnnotationManager};
use super::settings::DocumentSettings;
use super::types::{
    Addr, BlockType, EnumDefinition, HexdumpViewMode, ImmediateFormat, LabelKind, LabelType,
    OffsetRadix, SymbolicOffset, SymbolicOffsetBase, System,
};
use crate::parser::cartridge::ImportProfile;
use base64::Engine as _;
use base64::engine::general_purpose;
use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use serde::{Deserialize, Deserializer, Serialize, de};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::path::PathBuf;

/// Current project file format version.
/// Increment this constant for breaking changes and add a versioned migration path (such as
/// [`migrate_v1_to_v2`]).
pub const PROJECT_FORMAT_VERSION: u32 = 2;

/// Maximum permitted uncompressed size (`16 MiB`) when loading `raw_data_base64` from a project file.
pub const MAX_PROJECT_RAW_DATA_BYTES: usize = 16 * 1024 * 1024;

fn default_project_version() -> u32 {
    PROJECT_FORMAT_VERSION
}

fn default_v1_version() -> u32 {
    1
}

/// A symbolic label attached to a [`Location`] in [`AppState::labels`](super::app_state::AppState::labels).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Label {
    /// Symbolic identifier rendered in disassembly output.
    pub name: String,
    /// Semantic classification of the label (subroutine, branch target, pointer, etc.).
    pub label_type: LabelType,
    /// Provenance of the label (`User`, `Auto`, or `System`).
    pub kind: LabelKind,
}

/// A run-length encoded contiguous region of bytes that share one [`BlockType`] and collapsed state.
///
/// Unlike [`BlockItem::Block`](super::app_state::BlockItem::Block), which stores 16-bit [`Addr`] bounds,
/// `start` and `end` are inclusive zero-based byte offsets relative to `origin`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Block {
    /// Inclusive starting byte offset relative to `origin`.
    pub start: usize,
    /// Inclusive ending byte offset relative to `origin`.
    pub end: usize,
    /// Interpretation [`BlockType`] applied to the byte range `start..=end`.
    pub type_: BlockType,
    /// Whether the disassembly view collapses this block into a single summary line.
    #[serde(default)]
    pub collapsed: bool,
}

/// On-disk JSON representation of a saved `.regen2000proj` v2 project file.
///
/// Uses [`BTreeMap`] and [`BTreeSet`] for all location-keyed and name-keyed collections
/// to guarantee deterministic serialization order across save and load cycles.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectState {
    /// Schema format version (`2` for current builds).
    #[serde(default = "default_project_version")]
    pub version: u32,
    /// Base load address (origin) of the binary in 16-bit 6502 memory.
    pub origin: Addr,
    /// Explicit relocated and non-addressable [`AddressRegion`] definitions.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub address_regions: Vec<AddressRegion>,
    /// Gzip-compressed, Base64-encoded raw binary bytes.
    #[serde(rename = "raw_data_base64")]
    pub raw_data: String,
    /// Run-length encoded [`Block`] spans covering the binary payload.
    pub blocks: Vec<Block>,
    /// Persisted user [`Label`]s keyed by [`Location`].
    #[serde(default)]
    pub labels: BTreeMap<Location, Vec<Label>>,
    /// Persisted user annotations (comments, immediate formats, bookmarks, enums, target pins, and lexical scopes).
    #[serde(default)]
    pub annotations: AnnotationManager,
    /// Document-level disassembly and target platform settings.
    #[serde(default)]
    pub settings: DocumentSettings,
    /// Saved disassembly cursor [`Addr`].
    #[serde(default)]
    pub cursor_address: Option<Addr>,
    /// Saved disassembly cursor file byte offset (disambiguates overlays).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor_offset: Option<usize>,
    /// Saved Hex Dump view cursor [`Addr`].
    #[serde(default)]
    pub hex_dump_cursor_address: Option<Addr>,
    /// Saved Hex Dump view cursor file byte offset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hex_dump_cursor_offset: Option<usize>,
    /// Saved Sprites view cursor [`Addr`].
    #[serde(default)]
    pub sprites_cursor_address: Option<Addr>,
    /// Saved Sprites view cursor file byte offset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sprites_cursor_offset: Option<usize>,
    /// Name of the active right-hand companion pane, if visible.
    #[serde(default)]
    pub right_pane_visible: Option<String>,
    /// Saved Charset view cursor [`Addr`].
    #[serde(default)]
    pub charset_cursor_address: Option<Addr>,
    /// Saved Charset view cursor file byte offset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub charset_cursor_offset: Option<usize>,
    /// Saved Bitmap view cursor [`Addr`].
    #[serde(default)]
    pub bitmap_cursor_address: Option<Addr>,
    /// Saved Bitmap view cursor file byte offset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bitmap_cursor_offset: Option<usize>,
    /// Whether multicolor mode is enabled in the Sprites view.
    #[serde(default)]
    pub sprite_multicolor_mode: bool,
    /// Whether multicolor mode is enabled in the Charset view.
    #[serde(default)]
    pub charset_multicolor_mode: bool,
    /// Whether multicolor mode is enabled in the Bitmap view.
    #[serde(default)]
    pub bitmap_multicolor_mode: bool,
    /// Character encoding mode for the Hex Dump view (`PETSCII` or `Screencode`).
    #[serde(default)]
    pub hexdump_view_mode: HexdumpViewMode,
    /// Locations of user-defined manual block splitters.
    #[serde(default)]
    pub splitters: BTreeSet<Location>,
    /// Selected item index in the Blocks View list.
    #[serde(default)]
    pub blocks_view_cursor: Option<usize>,
    /// Project-local enum definitions keyed by enum name.
    #[serde(default)]
    pub enums: BTreeMap<String, EnumDefinition>,
    /// Per-project user-excluded locations that symbolic analysis always skips.
    /// Defaults to empty so existing project files load without errors.
    #[serde(default)]
    pub user_excluded_addresses: BTreeSet<Location>,
    /// Cartridge or binary import layout profile used when interpreting entry points and vectors.
    #[serde(default)]
    pub import_profile: ImportProfile,
}

/// Legacy v1 symbolic offset representation keyed by bare [`Addr`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct SymbolicOffsetV1 {
    /// Canonical base address.
    pub base: Addr,
    /// Signed displacement.
    pub offset: i16,
    /// Display radix.
    #[serde(default)]
    pub radix: OffsetRadix,
}

/// Legacy v1 per-address annotation entry.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct AddressEntryV1 {
    /// Auto-generated system comment.
    #[serde(default)]
    pub system_comment: Option<String>,
    /// User side comment.
    #[serde(default)]
    pub user_side_comment: Option<String>,
    /// User line comment.
    #[serde(default)]
    pub user_line_comment: Option<String>,
    /// Immediate format override.
    #[serde(default)]
    pub immediate_format: Option<ImmediateFormat>,
    /// Bookmark name.
    #[serde(default)]
    pub bookmark: Option<String>,
    /// Inclusive end [`Addr`] of a lexical scope.
    #[serde(default)]
    pub scope: Option<Addr>,
    /// Applied enum name.
    #[serde(default)]
    pub enum_usage: Option<String>,
    /// Tier 1 operand symbolic offset.
    #[serde(default)]
    pub operand_offset: Option<SymbolicOffsetV1>,
    /// Tier 2 address symbolic offset.
    #[serde(default)]
    pub address_offset: Option<SymbolicOffsetV1>,
}

/// Legacy v1 annotation manager supporting nested `"annotations"`/`"map"` objects, per-category
/// maps, and flattened [`Addr`]-keyed entries.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AnnotationManagerV1 {
    /// Deserialized v1 entries keyed by [`Addr`].
    pub entries: BTreeMap<Addr, AddressEntryV1>,
}

fn extract_v1_map<T, E>(
    raw_map: &mut BTreeMap<String, Value>,
    key: &str,
) -> Result<Option<BTreeMap<Addr, T>>, E>
where
    T: for<'a> Deserialize<'a>,
    E: de::Error,
{
    let Some(val) = raw_map.remove(key) else {
        return Ok(None);
    };
    if val.is_null() {
        return Ok(None);
    }
    serde_json::from_value(val).map(Some).map_err(E::custom)
}

fn merge_entry_v1(dst: &mut AddressEntryV1, src: AddressEntryV1) {
    if src.system_comment.is_some() {
        dst.system_comment = src.system_comment;
    }
    if src.user_side_comment.is_some() {
        dst.user_side_comment = src.user_side_comment;
    }
    if src.user_line_comment.is_some() {
        dst.user_line_comment = src.user_line_comment;
    }
    if src.immediate_format.is_some() {
        dst.immediate_format = src.immediate_format;
    }
    if src.bookmark.is_some() {
        dst.bookmark = src.bookmark;
    }
    if src.scope.is_some() {
        dst.scope = src.scope;
    }
    if src.enum_usage.is_some() {
        dst.enum_usage = src.enum_usage;
    }
    if src.operand_offset.is_some() {
        dst.operand_offset = src.operand_offset;
    }
    if src.address_offset.is_some() {
        dst.address_offset = src.address_offset;
    }
}

impl<'de> Deserialize<'de> for AnnotationManagerV1 {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let mut raw_map = BTreeMap::<String, Value>::deserialize(deserializer)?;
        let mut entries: BTreeMap<Addr, AddressEntryV1> = BTreeMap::new();

        if let Some(ann) = extract_v1_map::<AddressEntryV1, D::Error>(&mut raw_map, "annotations")?
        {
            entries.extend(ann);
        }
        if let Some(ann) = extract_v1_map::<AddressEntryV1, D::Error>(&mut raw_map, "map")? {
            for (addr, entry) in ann {
                merge_entry_v1(entries.entry(addr).or_default(), entry);
            }
        }
        if let Some(sys) = extract_v1_map::<String, D::Error>(&mut raw_map, "system_comments")? {
            for (addr, comment) in sys {
                entries.entry(addr).or_default().system_comment = Some(comment);
            }
        }
        if let Some(side) = extract_v1_map::<String, D::Error>(&mut raw_map, "user_side_comments")?
        {
            for (addr, comment) in side {
                entries.entry(addr).or_default().user_side_comment = Some(comment);
            }
        }
        if let Some(line) = extract_v1_map::<String, D::Error>(&mut raw_map, "user_line_comments")?
        {
            for (addr, comment) in line {
                entries.entry(addr).or_default().user_line_comment = Some(comment);
            }
        }
        if let Some(imm) =
            extract_v1_map::<ImmediateFormat, D::Error>(&mut raw_map, "immediate_value_formats")?
        {
            for (addr, fmt) in imm {
                entries.entry(addr).or_default().immediate_format = Some(fmt);
            }
        }
        if let Some(bm) = extract_v1_map::<String, D::Error>(&mut raw_map, "bookmarks")? {
            for (addr, mark) in bm {
                entries.entry(addr).or_default().bookmark = Some(mark);
            }
        }
        if let Some(sc) = extract_v1_map::<Addr, D::Error>(&mut raw_map, "scopes")? {
            for (addr, scope) in sc {
                entries.entry(addr).or_default().scope = Some(scope);
            }
        }
        if let Some(enums) = extract_v1_map::<String, D::Error>(&mut raw_map, "enum_usages")? {
            for (addr, en) in enums {
                entries.entry(addr).or_default().enum_usage = Some(en);
            }
        }
        if let Some(op_offsets) =
            extract_v1_map::<SymbolicOffsetV1, D::Error>(&mut raw_map, "operand_offsets")?
        {
            for (addr, sym) in op_offsets {
                entries.entry(addr).or_default().operand_offset = Some(sym);
            }
        }
        if let Some(addr_offsets) =
            extract_v1_map::<SymbolicOffsetV1, D::Error>(&mut raw_map, "address_offsets")?
        {
            for (addr, sym) in addr_offsets {
                entries.entry(addr).or_default().address_offset = Some(sym);
            }
        }

        // Preserve flattened numeric/address-keyed entries even when extra/unknown keys coexist.
        for (key, value) in raw_map {
            if let Ok(addr) = serde_json::from_value::<Addr>(Value::String(key))
                && value.is_object()
            {
                let entry: AddressEntryV1 =
                    serde_json::from_value(value).map_err(de::Error::custom)?;
                merge_entry_v1(entries.entry(addr).or_default(), entry);
            }
        }

        Ok(Self { entries })
    }
}

/// Legacy v1 `.regen2000proj` on-disk schema (missing `"version"` defaults to `1`).
#[derive(Debug, Clone, Deserialize)]
pub struct ProjectStateV1 {
    /// Schema version (defaults to `1`).
    #[serde(default = "default_v1_version")]
    pub version: u32,
    /// Load address (origin) of the binary.
    pub origin: Addr,
    /// Gzip-compressed, Base64-encoded raw binary bytes.
    #[serde(rename = "raw_data_base64")]
    pub raw_data: String,
    /// Run-length encoded [`Block`] spans.
    pub blocks: Vec<Block>,
    /// Persisted labels keyed by [`Addr`].
    #[serde(default)]
    pub labels: BTreeMap<Addr, Vec<Label>>,
    /// Flattened v1 annotations.
    #[serde(default, flatten)]
    pub annotations: AnnotationManagerV1,
    /// Document settings.
    #[serde(default)]
    pub settings: DocumentSettings,
    /// Saved disassembly cursor [`Addr`].
    #[serde(default)]
    pub cursor_address: Option<Addr>,
    /// Saved Hex Dump cursor [`Addr`].
    #[serde(default)]
    pub hex_dump_cursor_address: Option<Addr>,
    /// Saved Sprites cursor [`Addr`].
    #[serde(default)]
    pub sprites_cursor_address: Option<Addr>,
    /// Active right pane name.
    #[serde(default)]
    pub right_pane_visible: Option<String>,
    /// Saved Charset cursor [`Addr`].
    #[serde(default)]
    pub charset_cursor_address: Option<Addr>,
    /// Saved Bitmap cursor [`Addr`].
    #[serde(default)]
    pub bitmap_cursor_address: Option<Addr>,
    /// Sprites multicolor flag.
    #[serde(default)]
    pub sprite_multicolor_mode: bool,
    /// Charset multicolor flag.
    #[serde(default)]
    pub charset_multicolor_mode: bool,
    /// Bitmap multicolor flag.
    #[serde(default)]
    pub bitmap_multicolor_mode: bool,
    /// Hex Dump encoding mode.
    #[serde(default)]
    pub hexdump_view_mode: HexdumpViewMode,
    /// Splitter addresses.
    #[serde(default)]
    pub splitters: BTreeSet<Addr>,
    /// Blocks view cursor index.
    #[serde(default)]
    pub blocks_view_cursor: Option<usize>,
    /// Project-local enum definitions.
    #[serde(default)]
    pub enums: BTreeMap<String, EnumDefinition>,
    /// User-excluded addresses.
    #[serde(default)]
    pub user_excluded_addresses: BTreeSet<Addr>,
    /// Import profile.
    #[serde(default)]
    pub import_profile: ImportProfile,
}

/// Converts a v1 [`Addr`] to a v2 [`Location`] relative to `origin` and `raw_data_len`.
#[must_use]
pub fn addr_to_v1_location(addr: Addr, origin: Addr, raw_data_len: usize) -> Location {
    let off = addr.offset_from(origin);
    if off < raw_data_len {
        Location::Offset(off)
    } else {
        Location::External {
            addr,
            space: ExternalSpace::Base,
        }
    }
}

/// Losslessly migrates a decoded v1 [`ProjectStateV1`] payload to v2 [`ProjectState`].
///
/// Re-keys `Addr`-indexed labels, annotations, splitters, excludes, and saved cursors into v2
/// [`Location::Offset`] / [`ExternalSpace::Base`] entries, converts inclusive scope end addresses
/// into byte offsets clamped to `raw_data_len`, and stamps `version = PROJECT_FORMAT_VERSION` (`2`).
#[must_use]
pub fn migrate_v1_to_v2(v1: ProjectStateV1, raw_data_len: usize) -> ProjectState {
    let origin = v1.origin;

    let labels: BTreeMap<Location, Vec<Label>> = v1
        .labels
        .into_iter()
        .map(|(addr, lbls)| (addr_to_v1_location(addr, origin, raw_data_len), lbls))
        .collect();

    let mut annotations = AnnotationManager::default();
    let convert_sym = |sym: SymbolicOffsetV1| -> SymbolicOffset {
        SymbolicOffset {
            base: SymbolicOffsetBase::Location(addr_to_v1_location(sym.base, origin, raw_data_len)),
            offset: sym.offset,
            radix: sym.radix,
        }
    };
    for (addr, entry_v1) in v1.annotations.entries {
        let loc = addr_to_v1_location(addr, origin, raw_data_len);
        let scope = match (loc, entry_v1.scope) {
            (Location::Offset(start_off), Some(end_addr))
                if raw_data_len > 0 && end_addr >= addr =>
            {
                let end_off = end_addr.offset_from(origin);
                (start_off <= end_off).then(|| end_off.min(raw_data_len - 1))
            }
            _ => None,
        };
        annotations.update(loc, |entry: &mut AddressEntry| {
            entry.system_comment = entry_v1.system_comment;
            entry.user_side_comment = entry_v1.user_side_comment;
            entry.user_line_comment = entry_v1.user_line_comment;
            entry.immediate_format = entry_v1.immediate_format;
            entry.bookmark = entry_v1.bookmark;
            entry.scope = scope;
            entry.enum_usage = entry_v1.enum_usage;
            entry.operand_offset = entry_v1.operand_offset.map(convert_sym);
            entry.address_offset = entry_v1.address_offset.map(convert_sym);
        });
    }

    let splitters: BTreeSet<Location> = v1
        .splitters
        .into_iter()
        .map(|addr| addr_to_v1_location(addr, origin, raw_data_len))
        .collect();

    let user_excluded_addresses: BTreeSet<Location> = v1
        .user_excluded_addresses
        .into_iter()
        .map(|addr| addr_to_v1_location(addr, origin, raw_data_len))
        .collect();

    let cursor_to_offset = |cursor: Option<Addr>| -> Option<usize> {
        let addr = cursor?;
        let off = addr.offset_from(origin);
        (off < raw_data_len).then_some(off)
    };

    ProjectState {
        version: PROJECT_FORMAT_VERSION,
        origin,
        address_regions: Vec::new(),
        raw_data: v1.raw_data,
        blocks: v1.blocks,
        labels,
        annotations,
        settings: v1.settings,
        cursor_address: v1.cursor_address,
        cursor_offset: cursor_to_offset(v1.cursor_address),
        hex_dump_cursor_address: v1.hex_dump_cursor_address,
        hex_dump_cursor_offset: cursor_to_offset(v1.hex_dump_cursor_address),
        sprites_cursor_address: v1.sprites_cursor_address,
        sprites_cursor_offset: cursor_to_offset(v1.sprites_cursor_address),
        right_pane_visible: v1.right_pane_visible,
        charset_cursor_address: v1.charset_cursor_address,
        charset_cursor_offset: cursor_to_offset(v1.charset_cursor_address),
        bitmap_cursor_address: v1.bitmap_cursor_address,
        bitmap_cursor_offset: cursor_to_offset(v1.bitmap_cursor_address),
        sprite_multicolor_mode: v1.sprite_multicolor_mode,
        charset_multicolor_mode: v1.charset_multicolor_mode,
        bitmap_multicolor_mode: v1.bitmap_multicolor_mode,
        hexdump_view_mode: v1.hexdump_view_mode,
        splitters,
        blocks_view_cursor: v1.blocks_view_cursor,
        enums: v1.enums,
        user_excluded_addresses,
        import_profile: v1.import_profile,
    }
}

/// Transient UI restoration metadata and load-time diagnostics returned when loading a binary or project file.
#[derive(Debug, Clone)]
pub struct LoadedProjectData {
    /// Restored disassembly cursor [`Addr`].
    pub cursor_address: Option<Addr>,
    /// Restored disassembly cursor file byte offset.
    pub cursor_offset: Option<usize>,
    /// Restored Hex Dump view cursor [`Addr`].
    pub hex_dump_cursor_address: Option<Addr>,
    /// Restored Hex Dump view cursor file byte offset.
    pub hex_dump_cursor_offset: Option<usize>,
    /// Restored Sprites view cursor [`Addr`].
    pub sprites_cursor_address: Option<Addr>,
    /// Restored Sprites view cursor file byte offset.
    pub sprites_cursor_offset: Option<usize>,
    /// Restored right-hand pane identifier, if any.
    pub right_pane_visible: Option<String>,
    /// Restored Charset view cursor [`Addr`].
    pub charset_cursor_address: Option<Addr>,
    /// Restored Charset view cursor file byte offset.
    pub charset_cursor_offset: Option<usize>,
    /// Restored Bitmap view cursor [`Addr`].
    pub bitmap_cursor_address: Option<Addr>,
    /// Restored Bitmap view cursor file byte offset.
    pub bitmap_cursor_offset: Option<usize>,
    /// Restored Sprites view multicolor flag.
    pub sprite_multicolor_mode: bool,
    /// Restored Charset view multicolor flag.
    pub charset_multicolor_mode: bool,
    /// Restored Bitmap view multicolor flag, if specified by the project or loader.
    pub bitmap_multicolor_mode: Option<bool>,
    /// Restored Hex Dump character encoding mode.
    pub hexdump_view_mode: HexdumpViewMode,
    /// Restored selected item index in the Blocks View.
    pub blocks_view_cursor: Option<usize>,
    /// High-entropy warning value if the loaded binary appears packed/compressed.
    pub entropy_warning: Option<f32>,
    /// Suggested entry point [`Addr`] detected by the file parser or BASIC `SYS` stub.
    pub suggested_entry_point: Option<Addr>,
    /// Suggested target [`System`] inferred from the container or load address.
    pub suggested_system: Option<System>,
    /// Name of the detected binary packer from the packer registry, if any.
    pub detected_packer: Option<String>,
    /// Suggested cartridge import profile detected from the loaded binary or `.crt` image.
    pub suggested_import_profile: ImportProfile,
    /// Human-readable cartridge hardware or vector diagnostic hint for `ImportContextDialog`.
    pub cartridge_hint: Option<String>,
    /// Original schema version (`Some(v)`) when migrated in memory from `v < `[`PROJECT_FORMAT_VERSION`].
    pub migrated_from_version: Option<u32>,
}

/// Metadata describing the backup created before upgrading a legacy `.regen2000proj` file.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct LegacyProjectBackup {
    /// Destination path where the original legacy bytes were preserved.
    pub path: PathBuf,
    /// Schema version of the backed-up project file (for example, `1`).
    pub version: u32,
}

/// Result metadata returned by [`AppState::save_project`](super::app_state::AppState::save_project).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct SaveProjectOutcome {
    /// Backup created before overwriting an older schema file on disk, if any.
    pub backup: Option<LegacyProjectBackup>,
}

impl SaveProjectOutcome {
    /// Formats a concise user-facing status bar message for a completed project save.
    #[must_use]
    pub fn format_saved_message(&self, filename: &str) -> String {
        let Some(backup) = &self.backup else {
            return format!("Saved: {filename}");
        };
        let backup_name = backup
            .path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy();
        format!(
            "Saved: {filename} (v{} backup: {backup_name})",
            backup.version
        )
    }
}

/// Snapshot of transient UI cursor and view settings captured when saving a `.regen2000proj` file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProjectSaveContext {
    /// Current disassembly cursor [`Addr`].
    pub cursor_address: Option<Addr>,
    /// Current disassembly cursor file byte offset.
    pub cursor_offset: Option<usize>,
    /// Current Hex Dump view cursor [`Addr`].
    pub hex_dump_cursor_address: Option<Addr>,
    /// Current Hex Dump view cursor file byte offset.
    pub hex_dump_cursor_offset: Option<usize>,
    /// Current Sprites view cursor [`Addr`].
    pub sprites_cursor_address: Option<Addr>,
    /// Current Sprites view cursor file byte offset.
    pub sprites_cursor_offset: Option<usize>,
    /// Active right-hand pane identifier, if visible.
    pub right_pane_visible: Option<String>,
    /// Current Charset view cursor [`Addr`].
    pub charset_cursor_address: Option<Addr>,
    /// Current Charset view cursor file byte offset.
    pub charset_cursor_offset: Option<usize>,
    /// Current Bitmap view cursor [`Addr`].
    pub bitmap_cursor_address: Option<Addr>,
    /// Current Bitmap view cursor file byte offset.
    pub bitmap_cursor_offset: Option<usize>,
    /// Whether Sprites view multicolor mode is enabled.
    pub sprite_multicolor_mode: bool,
    /// Whether Charset view multicolor mode is enabled.
    pub charset_multicolor_mode: bool,
    /// Whether Bitmap view multicolor mode is enabled.
    pub bitmap_multicolor_mode: bool,
    /// Active Hex Dump character encoding mode.
    pub hexdump_view_mode: HexdumpViewMode,
    /// Manual block splitter locations.
    pub splitters: BTreeSet<Location>,
    /// Selected item index in the Blocks View list.
    pub blocks_view_cursor: Option<usize>,
}

/// Encode raw byte data to a base64 string.
///
/// # Errors
/// Returns an error if compression fails.
pub fn encode_raw_data_to_base64(data: &[u8]) -> anyhow::Result<String> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(data)?;
    let compressed_data = encoder.finish()?;
    Ok(general_purpose::STANDARD.encode(compressed_data))
}

/// Decode a base64 string to raw byte data.
///
/// # Errors
/// Returns an error if decoding or decompression fails, or if the decompressed payload exceeds
/// [`MAX_PROJECT_RAW_DATA_BYTES`].
pub fn decode_raw_data_from_base64(data: &str) -> anyhow::Result<Vec<u8>> {
    let decoded_compressed = general_purpose::STANDARD.decode(data)?;
    let decoder = GzDecoder::new(&decoded_compressed[..]);
    let mut limited = decoder.take((MAX_PROJECT_RAW_DATA_BYTES as u64) + 1);
    let mut raw_data = Vec::new();
    limited.read_to_end(&mut raw_data)?;
    if raw_data.len() > MAX_PROJECT_RAW_DATA_BYTES {
        anyhow::bail!(
            "Decompressed project raw data exceeds maximum allowed size of {MAX_PROJECT_RAW_DATA_BYTES} bytes"
        );
    }
    Ok(raw_data)
}

/// Compresses per-byte [`BlockType`]s and inclusive collapsed `(start_offset, end_offset)` ranges
/// into contiguous [`Block`] spans.
///
/// `collapsed_ranges` may be unsorted, adjacent, or overlapping. The function ignores inverted
/// `start > end` pairs. It runs in `O(N)` when `collapsed_ranges` is empty and `O(N + C log C)` otherwise.
#[must_use]
pub fn compress_block_types(
    types: &[BlockType],
    collapsed_ranges: &[(usize, usize)],
) -> Vec<Block> {
    if types.is_empty() {
        return Vec::new();
    }

    let mut ranges = Vec::new();
    let mut start = 0;
    let mut current_type = types[0];

    // Fast-path when no blocks are collapsed (common case).
    if collapsed_ranges.is_empty() {
        for (i, &t) in types.iter().enumerate().skip(1) {
            if t != current_type {
                ranges.push(Block {
                    start,
                    end: i - 1,
                    type_: current_type,
                    collapsed: false,
                });
                start = i;
                current_type = t;
            }
        }
        ranges.push(Block {
            start,
            end: types.len() - 1,
            type_: current_type,
            collapsed: false,
        });
        return ranges;
    }

    // Sort valid collapsed ranges by (start, end) so we can advance a single cursor in O(N + C log C).
    let mut sorted_collapsed: Vec<(usize, usize)> = collapsed_ranges
        .iter()
        .copied()
        .filter(|&(s, e)| s <= e)
        .collect();
    sorted_collapsed.sort_unstable_by_key(|&(s, e)| (s, e));

    // Monotonic single-cursor membership check for monotonically increasing `idx`.
    // Even if a wider range `(10, 14)` encloses a narrower range `(11, 12)`, `range_cursor`
    // stays anchored on `(10, 14)` until `idx == 15`, at which point the `while` loop advances
    // past both `(10, 14)` and `(11, 12)` because both have `end < 15`.
    let mut range_cursor = 0;
    let mut is_collapsed = |idx: usize| -> bool {
        while range_cursor < sorted_collapsed.len() && sorted_collapsed[range_cursor].1 < idx {
            range_cursor += 1;
        }
        range_cursor < sorted_collapsed.len() && idx >= sorted_collapsed[range_cursor].0
    };

    let mut current_collapsed = is_collapsed(0);

    for (i, t) in types.iter().enumerate().skip(1) {
        let collapsed = is_collapsed(i);
        if *t != current_type || collapsed != current_collapsed {
            ranges.push(Block {
                start,
                end: i - 1,
                type_: current_type,
                collapsed: current_collapsed,
            });
            start = i;
            current_type = *t;
            current_collapsed = collapsed;
        }
    }

    // Last range
    ranges.push(Block {
        start,
        end: types.len() - 1,
        type_: current_type,
        collapsed: current_collapsed,
    });

    ranges
}

/// Expanded per-byte block classifications and collapsed block ranges decoded from [`Block`] spans.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpandedBlocks {
    /// Per-byte [`BlockType`] classification matching the binary length.
    pub block_types: Vec<BlockType>,
    /// Inclusive collapsed byte offset `(start, end)` ranges.
    pub collapsed_ranges: Vec<(usize, usize)>,
}

/// Expands run-length encoded [`Block`] spans into per-byte [`BlockType`] entries
/// and inclusive collapsed offset ranges.
///
/// Uncovered indices default to [`BlockType::Code`]. The function clamps any [`Block::end`] that
/// exceeds `len - 1` to `len - 1`.
#[must_use]
pub fn expand_blocks(ranges: &[Block], len: usize) -> ExpandedBlocks {
    if len == 0 {
        return ExpandedBlocks {
            block_types: Vec::new(),
            collapsed_ranges: Vec::new(),
        };
    }

    let mut block_types = vec![BlockType::Code; len];
    let mut collapsed_ranges = Vec::new();

    for range in ranges {
        let end = range.end.min(len - 1);
        if range.start <= end {
            if range.collapsed {
                collapsed_ranges.push((range.start, end));
            }
            block_types[range.start..=end].fill(range.type_);
        }
    }

    ExpandedBlocks {
        block_types,
        collapsed_ranges,
    }
}

#[cfg(test)]
mod serialization_tests {
    use super::*;

    #[test]
    fn test_compress_block_types() {
        let types = vec![
            BlockType::Code,
            BlockType::Code,
            BlockType::DataByte,
            BlockType::DataByte,
            BlockType::Code,
        ];
        let empty_collapsed: Vec<(usize, usize)> = Vec::new();
        let ranges = compress_block_types(&types, &empty_collapsed);
        assert_eq!(ranges.len(), 3);
        assert_eq!(ranges[0].start, 0);
        assert_eq!(ranges[0].end, 1);
        assert_eq!(ranges[0].type_, BlockType::Code);
        assert!(!ranges[0].collapsed);

        assert_eq!(ranges[1].start, 2);
        assert_eq!(ranges[1].end, 3);
        assert_eq!(ranges[1].type_, BlockType::DataByte);

        assert_eq!(ranges[2].start, 4);
        assert_eq!(ranges[2].end, 4);
        assert_eq!(ranges[2].type_, BlockType::Code);
    }

    #[test]
    fn test_compress_block_types_unsorted_collapsed_ranges() {
        let types = vec![BlockType::DataByte; 20];
        let unsorted = vec![(12, 15), (2, 5)];
        let sorted = vec![(2, 5), (12, 15)];

        let blocks_unsorted = compress_block_types(&types, &unsorted);
        let blocks_sorted = compress_block_types(&types, &sorted);

        assert_eq!(blocks_unsorted, blocks_sorted);
        assert_eq!(
            blocks_unsorted,
            vec![
                Block {
                    start: 0,
                    end: 1,
                    type_: BlockType::DataByte,
                    collapsed: false,
                },
                Block {
                    start: 2,
                    end: 5,
                    type_: BlockType::DataByte,
                    collapsed: true,
                },
                Block {
                    start: 6,
                    end: 11,
                    type_: BlockType::DataByte,
                    collapsed: false,
                },
                Block {
                    start: 12,
                    end: 15,
                    type_: BlockType::DataByte,
                    collapsed: true,
                },
                Block {
                    start: 16,
                    end: 19,
                    type_: BlockType::DataByte,
                    collapsed: false,
                },
            ]
        );
    }

    #[test]
    fn test_compress_block_types_adjacent_and_overlapping_collapsed_ranges() {
        let types = vec![BlockType::DataByte; 16];
        // Adjacent (0..=3, 4..=7), overlapping (10..=14, 11..=12, 12..=15), and duplicate (0..=3)
        let collapsed = vec![(12, 15), (0, 3), (11, 12), (4, 7), (10, 14), (0, 3)];

        let blocks = compress_block_types(&types, &collapsed);

        // Verify against reference per-byte linear scan
        for (idx, _) in types.iter().enumerate() {
            let expected_collapsed = collapsed.iter().any(|(s, e)| idx >= *s && idx <= *e);
            let actual_block = blocks
                .iter()
                .find(|b| idx >= b.start && idx <= b.end)
                .expect("block covering byte index should exist");
            assert_eq!(
                actual_block.collapsed, expected_collapsed,
                "Mismatch at index {idx}"
            );
        }
    }

    #[test]
    fn test_expand_blocks() {
        let ranges = vec![
            Block {
                start: 0,
                end: 1,
                type_: BlockType::Code,
                collapsed: false,
            },
            Block {
                start: 2,
                end: 3,
                type_: BlockType::DataByte,
                collapsed: true,
            },
            Block {
                start: 4,
                end: 4,
                type_: BlockType::Code,
                collapsed: false,
            },
        ];
        let expanded = expand_blocks(&ranges, 5);
        assert_eq!(expanded.block_types.len(), 5);
        assert_eq!(expanded.block_types[0], BlockType::Code);
        assert_eq!(expanded.block_types[1], BlockType::Code);
        assert_eq!(expanded.block_types[2], BlockType::DataByte);
        assert_eq!(expanded.block_types[3], BlockType::DataByte);
        assert_eq!(expanded.block_types[4], BlockType::Code);

        assert_eq!(expanded.collapsed_ranges.len(), 1);
        assert_eq!(expanded.collapsed_ranges[0], (2, 3));
    }

    #[test]
    fn test_expand_blocks_zero_len_with_non_empty_ranges() {
        let ranges = vec![Block {
            start: 0,
            end: 5,
            type_: BlockType::DataByte,
            collapsed: true,
        }];
        let expanded = expand_blocks(&ranges, 0);
        assert!(expanded.block_types.is_empty());
        assert!(expanded.collapsed_ranges.is_empty());
    }

    #[test]
    fn test_encode_decode_raw_data() {
        let data: Vec<u8> = (0..100).collect();
        let encoded = encode_raw_data_to_base64(&data).expect("raw bytes should base64-encode");
        // Base64 string should not contain spaces
        assert!(!encoded.contains(' '));

        let decoded = decode_raw_data_from_base64(&encoded).expect("valid base64 should decode");
        assert_eq!(data, decoded);
    }

    #[test]
    fn test_label_type_format_label() {
        // Test zero page addresses with types that should use 4 digits
        assert_eq!(
            LabelType::ExternalJump.format_label(0xFF),
            "e_00FF",
            "ExternalJump in ZP should use 4 digits"
        );
        assert_eq!(
            LabelType::AbsoluteAddress.format_label(0xA0),
            "a_00A0",
            "AbsoluteAddress in ZP should use 4 digits"
        );
        assert_eq!(
            LabelType::Field.format_label(0x10),
            "f_0010",
            "Field in ZP should use 4 digits"
        );
        assert_eq!(
            LabelType::Pointer.format_label(0xFB),
            "p_00FB",
            "Pointer in ZP should use 4 digits"
        );

        // Test zero page addresses with types that should use 2 digits
        assert_eq!(
            LabelType::ZeroPageField.format_label(0xFF),
            "zpf_FF",
            "ZeroPageField in ZP should use 2 digits"
        );
        assert_eq!(
            LabelType::ZeroPagePointer.format_label(0xFB),
            "zpp_FB",
            "ZeroPagePointer in ZP should use 2 digits"
        );
        assert_eq!(
            LabelType::Jump.format_label(0x10),
            "j_10",
            "Jump in ZP should use 2 digits"
        );
        assert_eq!(
            LabelType::Subroutine.format_label(0x20),
            "s_20",
            "Subroutine in ZP should use 2 digits"
        );

        // Test non-zero page addresses (all should use 4 digits)
        assert_eq!(
            LabelType::Jump.format_label(0x1000),
            "j_1000",
            "Jump outside ZP should use 4 digits"
        );
        assert_eq!(
            LabelType::Subroutine.format_label(0xC000),
            "s_C000",
            "Subroutine outside ZP should use 4 digits"
        );
        assert_eq!(
            LabelType::Field.format_label(0x1234),
            "f_1234",
            "Field outside ZP should use 4 digits"
        );
        assert_eq!(
            LabelType::Pointer.format_label(0xD020),
            "p_D020",
            "Pointer outside ZP should use 4 digits"
        );
    }

    #[test]
    fn test_enum_definition_conversions_and_serialization() {
        use super::super::types::RawEnumDefinition;

        let mut raw_variants = BTreeMap::new();
        raw_variants.insert("1".to_string(), "ON".to_string());
        raw_variants.insert("0x10".to_string(), "START".to_string());
        raw_variants.insert("$20".to_string(), "STOP".to_string());

        let raw = RawEnumDefinition {
            name: "status".to_string(),
            description: Some("System status flags".to_string()),
            variants: raw_variants,
        };

        let def = EnumDefinition::from(raw);
        assert_eq!(def.name, "status");
        assert_eq!(def.description, Some("System status flags".to_string()));
        assert_eq!(def.variants.get(&1), Some(&"ON".to_string()));
        assert_eq!(def.variants.get(&0x10), Some(&"START".to_string()));
        assert_eq!(def.variants.get(&0x20), Some(&"STOP".to_string()));

        // Convert back
        let raw_back = RawEnumDefinition::from(def);
        assert_eq!(raw_back.name, "status");
        assert_eq!(
            raw_back.description,
            Some("System status flags".to_string())
        );
        assert_eq!(raw_back.variants.get("0x01"), Some(&"ON".to_string()));
        assert_eq!(raw_back.variants.get("0x10"), Some(&"START".to_string()));
        assert_eq!(raw_back.variants.get("0x20"), Some(&"STOP".to_string()));

        // Serialize Raw to TOML
        let toml_str =
            toml::to_string_pretty(&raw_back).expect("enum definition should serialize to TOML");
        assert!(toml_str.contains("description = \"System status flags\""));
        assert!(toml_str.contains("0x10 = \"START\""));
    }

    #[test]
    fn test_annotation_manager_v1_legacy_and_structured_compat() {
        let legacy_json = r#"{
            "user_side_comments": { "4096": "Legacy side comment" },
            "user_line_comments": { "4096": "Legacy line comment" },
            "bookmarks": { "8192": "Start of main" },
            "scopes": { "4096": 4112 },
            "operand_offsets": { "8192": { "base": 49408, "offset": -1 } },
            "address_offsets": { "252": { "base": 251, "offset": 1, "radix": "Hex" } }
        }"#;

        let v1_mgr: AnnotationManagerV1 =
            serde_json::from_str(legacy_json).expect("legacy v1 annotations should parse");
        assert_eq!(
            v1_mgr.entries[&Addr(4096)].user_side_comment.as_deref(),
            Some("Legacy side comment")
        );
        assert_eq!(v1_mgr.entries[&Addr(4096)].scope, Some(Addr(4112)));
        assert_eq!(
            v1_mgr.entries[&Addr(8192)].operand_offset,
            Some(SymbolicOffsetV1 {
                base: Addr(49408),
                offset: -1,
                radix: OffsetRadix::Decimal,
            })
        );
        assert_eq!(
            v1_mgr.entries[&Addr(252)].address_offset,
            Some(SymbolicOffsetV1 {
                base: Addr(251),
                offset: 1,
                radix: OffsetRadix::Hex,
            })
        );
    }

    #[test]
    fn test_migrate_v1_to_v2_lossless() {
        let raw_bytes = vec![0xEA; 32];
        let raw_b64 = encode_raw_data_to_base64(&raw_bytes).expect("encode raw");
        let mut labels = BTreeMap::new();
        labels.insert(
            Addr(0x1004),
            vec![Label {
                name: "inside".to_string(),
                label_type: LabelType::Subroutine,
                kind: LabelKind::User,
            }],
        );
        labels.insert(
            Addr(0xD020),
            vec![Label {
                name: "vic_border".to_string(),
                label_type: LabelType::Field,
                kind: LabelKind::User,
            }],
        );

        let mut v1_ann_entries = BTreeMap::new();
        v1_ann_entries.insert(
            Addr(0x1000),
            AddressEntryV1 {
                user_side_comment: Some("start".to_string()),
                scope: Some(Addr(0x1050)), // clamps to raw_data_len - 1 (31)
                operand_offset: Some(SymbolicOffsetV1 {
                    base: Addr(0x1004),
                    offset: -1,
                    radix: OffsetRadix::Decimal,
                }),
                ..Default::default()
            },
        );
        v1_ann_entries.insert(
            Addr(0x00FC),
            AddressEntryV1 {
                address_offset: Some(SymbolicOffsetV1 {
                    base: Addr(0x00FB),
                    offset: 1,
                    radix: OffsetRadix::Hex,
                }),
                ..Default::default()
            },
        );

        let v1 = ProjectStateV1 {
            version: 1,
            origin: Addr(0x1000),
            raw_data: raw_b64,
            blocks: vec![],
            labels,
            annotations: AnnotationManagerV1 {
                entries: v1_ann_entries,
            },
            settings: DocumentSettings::default(),
            cursor_address: Some(Addr(0x1004)),
            hex_dump_cursor_address: None,
            sprites_cursor_address: None,
            right_pane_visible: None,
            charset_cursor_address: None,
            bitmap_cursor_address: None,
            sprite_multicolor_mode: false,
            charset_multicolor_mode: false,
            bitmap_multicolor_mode: false,
            hexdump_view_mode: HexdumpViewMode::default(),
            splitters: [Addr(0x1008), Addr(0x2000)].into_iter().collect(),
            blocks_view_cursor: None,
            enums: BTreeMap::new(),
            user_excluded_addresses: [Addr(0xFFD2)].into_iter().collect(),
            import_profile: ImportProfile::Standard,
        };

        let v2 = migrate_v1_to_v2(v1, raw_bytes.len());
        assert_eq!(v2.version, PROJECT_FORMAT_VERSION);
        assert_eq!(v2.cursor_offset, Some(4));
        assert!(v2.labels.contains_key(&Location::Offset(4)));
        assert!(
            v2.labels
                .contains_key(&Location::external_base(Addr(0xD020)))
        );
        assert!(v2.splitters.contains(&Location::Offset(8)));
        assert!(
            v2.splitters
                .contains(&Location::external_base(Addr(0x2000)))
        );
        assert!(
            v2.user_excluded_addresses
                .contains(&Location::external_base(Addr(0xFFD2)))
        );
        assert_eq!(v2.annotations.scopes().get(&0), Some(&31));
        assert_eq!(
            v2.annotations
                .get(Location::Offset(0))
                .and_then(|e| e.operand_offset),
            Some(SymbolicOffset {
                base: SymbolicOffsetBase::Location(Location::Offset(4)),
                offset: -1,
                radix: OffsetRadix::Decimal,
            })
        );
        assert_eq!(
            v2.annotations
                .get(Location::external_base(Addr(0x00FC)))
                .and_then(|e| e.address_offset),
            Some(SymbolicOffset {
                base: SymbolicOffsetBase::Location(Location::external_base(Addr(0x00FB))),
                offset: 1,
                radix: OffsetRadix::Hex,
            })
        );
    }

    #[test]
    fn test_v1_annotation_manager_preserves_flattened_entries_with_extra_keys() {
        let json = r#"{
            "notes": "wip",
            "annotations": {},
            "2049": { "user_side_comment": "entry" },
            "4096": { "bookmark": "main", "immediate_format": "Hex" }
        }"#;
        let parsed: AnnotationManagerV1 =
            serde_json::from_str(json).expect("deserialize hybrid v1 annotations");
        assert_eq!(parsed.entries.len(), 2);
        assert_eq!(
            parsed.entries[&Addr(2049)].user_side_comment.as_deref(),
            Some("entry")
        );
        assert_eq!(
            parsed.entries[&Addr(4096)].bookmark.as_deref(),
            Some("main")
        );
        assert_eq!(
            parsed.entries[&Addr(4096)].immediate_format,
            Some(ImmediateFormat::Hex)
        );
    }

    #[test]
    fn test_migrate_v1_to_v2_rejects_wrapped_invalid_scope() {
        let mut entries = BTreeMap::new();
        // Origin $FFF0 with 8-byte binary ($FFF0..$FFF7): scope @ $FFF2 with end $FFE0 wraps around!
        entries.insert(
            Addr(0xFFF2),
            AddressEntryV1 {
                scope: Some(Addr(0xFFE0)),
                ..Default::default()
            },
        );
        let v1 = ProjectStateV1 {
            version: 1,
            origin: Addr(0xFFF0),
            raw_data: encode_raw_data_to_base64(&[0xEA; 8]).expect("encode raw"),
            blocks: Vec::new(),
            labels: BTreeMap::new(),
            annotations: AnnotationManagerV1 { entries },
            settings: DocumentSettings::default(),
            cursor_address: None,
            hex_dump_cursor_address: None,
            sprites_cursor_address: None,
            right_pane_visible: None,
            charset_cursor_address: None,
            bitmap_cursor_address: None,
            sprite_multicolor_mode: false,
            charset_multicolor_mode: false,
            bitmap_multicolor_mode: false,
            hexdump_view_mode: HexdumpViewMode::default(),
            splitters: BTreeSet::new(),
            blocks_view_cursor: None,
            enums: BTreeMap::new(),
            user_excluded_addresses: BTreeSet::new(),
            import_profile: ImportProfile::Standard,
        };
        let v2 = migrate_v1_to_v2(v1, 8);
        assert!(
            v2.annotations.scopes().is_empty(),
            "wrapped/OOB v1 scope must not be imported"
        );
    }

    #[test]
    fn test_migrate_v1_to_v2_preserves_unnamed_bookmark() {
        let raw_b64 = encode_raw_data_to_base64(&[0xEA; 0x0320]).expect("encode raw");
        let v1_json = serde_json::json!({
            "version": 1,
            "origin": 4096,
            "raw_data_base64": raw_b64,
            "blocks": [],
            "user_side_comments": { "4864": "Scroll screen downward" },
            "bookmarks": { "4864": "", "4880": "" }
        });
        let v1: ProjectStateV1 = serde_json::from_value(v1_json).expect("parse v1 project");
        let v2 = migrate_v1_to_v2(v1, 0x0320);
        let serialized = serde_json::to_string(&v2).expect("serialize v2 project");
        let roundtripped: ProjectState =
            serde_json::from_str(&serialized).expect("deserialize v2 project");

        assert_eq!(
            roundtripped
                .annotations
                .get(Location::Offset(0x0300))
                .and_then(|e| e.bookmark.as_deref()),
            Some("")
        );
        assert_eq!(
            roundtripped
                .annotations
                .get(Location::Offset(0x0300))
                .and_then(|e| e.user_side_comment.as_deref()),
            Some("Scroll screen downward")
        );
        assert_eq!(
            roundtripped
                .annotations
                .get(Location::Offset(0x0310))
                .and_then(|e| e.bookmark.as_deref()),
            Some("")
        );
    }

    #[test]
    fn test_v1_annotation_manager_merges_split_and_flattened_same_address() {
        let json = r#"{
            "bookmarks": { "4096": "" },
            "enum_usages": { "4096": "VicIIColors" },
            "4096": { "user_side_comment": "entry" }
        }"#;
        let parsed: AnnotationManagerV1 =
            serde_json::from_str(json).expect("deserialize hybrid v1 annotations");
        let entry = parsed.entries.get(&Addr(4096)).expect("entry at $1000");
        assert_eq!(entry.bookmark.as_deref(), Some(""));
        assert_eq!(entry.enum_usage.as_deref(), Some("VicIIColors"));
        assert_eq!(entry.user_side_comment.as_deref(), Some("entry"));
    }

    #[test]
    fn test_save_project_outcome_format_saved_message() {
        let plain = SaveProjectOutcome::default();
        assert_eq!(
            plain.format_saved_message("demo.regen2000proj"),
            "Saved: demo.regen2000proj"
        );

        let with_backup = SaveProjectOutcome {
            backup: Some(LegacyProjectBackup {
                path: PathBuf::from("/tmp/demo.regen2000proj.v1.bak"),
                version: 1,
            }),
        };
        assert_eq!(
            with_backup.format_saved_message("demo.regen2000proj"),
            "Saved: demo.regen2000proj (v1 backup: demo.regen2000proj.v1.bak)"
        );
    }

    #[test]
    fn test_decode_raw_data_rejects_oversized_gzip_bomb() {
        let oversized = vec![0u8; MAX_PROJECT_RAW_DATA_BYTES + 1024];
        let encoded =
            encode_raw_data_to_base64(&oversized).expect("compress oversized test buffer");
        let err = decode_raw_data_from_base64(&encoded)
            .expect_err("oversized decompressed payload must be rejected");
        assert!(
            err.to_string().contains("exceeds maximum allowed size"),
            "unexpected error: {err}"
        );
    }
}
