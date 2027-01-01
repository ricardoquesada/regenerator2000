//! Undoable state mutation commands and the [`UndoStack`] history manager.
//!
//! Defines [`Command`] variants for all user-facing [`AppState`] edits, including labels,
//! comments, block types, scopes, address regions, target pins, enums, and Tier 1/Tier 2
//! symbolic offsets. [`UndoStack`] manages chronological undo and redo history.

use crate::analyzer;
use crate::state::{
    Addr, AddressRegion, AppState, BlockType, EnumDefinition, ImmediateFormat, Label, LabelKind,
    LabelType, Location, SymbolicOffset, TargetSpace, XRef,
};
use std::collections::{BTreeMap, HashSet};
use std::ops::Range;

/// Represents an executable and undoable state mutation command.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
#[allow(clippy::enum_variant_names)]
pub enum Command {
    /// Sets the [`BlockType`] classification for a byte index range.
    SetBlockType {
        /// Byte offset range in `raw_data`.
        range: Range<usize>,
        /// Block type to apply to `range`.
        new_type: BlockType,
        /// Previous block types in `range` for undo.
        old_types: Vec<BlockType>,
    },
    /// Sets or removes labels at `location`.
    SetLabel {
        /// Target [`Location`].
        location: Location,
        /// Replacement label list, or `None` to remove all labels at `location`.
        new_label: Option<Vec<Label>>,
        /// Previous label list at `location` for undo.
        old_label: Option<Vec<Label>>,
    },
    /// Replaces labels and cross-references with the output of an analysis pass.
    SetAnalysisData {
        /// Replacement label map indexed by [`Location`].
        labels: BTreeMap<Location, Vec<Label>>,
        /// Replacement cross-reference map indexed by target [`Location`].
        cross_refs: BTreeMap<Location, Vec<XRef>>,
        /// Previous label map for undo.
        old_labels: BTreeMap<Location, Vec<Label>>,
        /// Previous cross-reference map for undo.
        old_cross_refs: BTreeMap<Location, Vec<XRef>>,
    },
    /// Sets or removes a user side comment at `location`.
    SetUserSideComment {
        /// Target [`Location`].
        location: Location,
        /// New side comment text, or `None` to clear the comment.
        new_comment: Option<String>,
        /// Previous side comment text for undo.
        old_comment: Option<String>,
    },
    /// Sets or removes a user line comment above `location`.
    SetUserLineComment {
        /// Target [`Location`].
        location: Location,
        /// New line comment text, or `None` to clear the comment.
        new_comment: Option<String>,
        /// Previous line comment text for undo.
        old_comment: Option<String>,
    },
    /// Changes the base load address (`base_origin`) of the binary.
    ChangeOrigin {
        /// New 16-bit base origin address.
        new_origin: Addr,
        /// Previous 16-bit base origin address for undo.
        old_origin: Addr,
    },
    /// Sets or clears the [`ImmediateFormat`] display override at `location`.
    SetImmediateFormat {
        /// Target instruction [`Location`].
        location: Location,
        /// New immediate operand format, or `None` to use default formatting.
        new_format: Option<ImmediateFormat>,
        /// Previous immediate operand format for undo.
        old_format: Option<ImmediateFormat>,
    },
    /// Collapses a byte-offset block range in the disassembly view.
    CollapseBlock {
        /// Inclusive `(start_offset, end_offset)` byte range to collapse.
        range: (usize, usize),
    },
    /// Expands a previously collapsed byte-offset block range.
    UncollapseBlock {
        /// Inclusive `(start_offset, end_offset)` byte range to expand.
        range: (usize, usize),
    },
    /// Toggles a virtual block splitter at `location`.
    ToggleSplitter {
        /// Target [`Location`].
        location: Location,
    },
    /// Imports a batch of `(Location, Label)` pairs from an external symbol source.
    ImportLabels {
        /// Imported `(location, label)` pairs.
        new_labels: Vec<(Location, Label)>,
        /// Snapshot of `state.labels` before the import for undo.
        old_labels: BTreeMap<Location, Vec<Label>>,
    },
    /// Adds or updates a lexical scope spanning `start..=end` byte offsets.
    AddScope {
        /// Inclusive start byte offset of the scope.
        start: usize,
        /// Inclusive end byte offset of the scope.
        end: usize,
        /// Previous end byte offset at `start` for undo.
        old_end: Option<usize>,
    },
    /// Removes the lexical scope that starts at byte offset `start`.
    RemoveScope {
        /// Start byte offset of the scope to remove.
        start: usize,
        /// Previous end byte offset of the removed scope for undo.
        old_end: usize,
    },
    /// Sets or clears scoped zero-page variable aliases on the lexical scope starting at `start`.
    SetScopeVars {
        /// Inclusive start byte offset of the target scope.
        start: usize,
        /// Replacement zero-page variable aliases (`$00..=$FF` -> identifier).
        new_vars: BTreeMap<Addr, String>,
        /// Previous zero-page variable aliases for undo.
        old_vars: BTreeMap<Addr, String>,
    },
    /// Sets or clears a named bookmark at `location`.
    SetBookmark {
        /// Target [`Location`].
        location: Location,
        /// Bookmark name, or `None` to remove the bookmark.
        new_name: Option<String>,
        /// Previous bookmark name for undo.
        old_name: Option<String>,
    },
    /// Adds or removes `location` from the user-excluded system label set.
    SetUserExcludedAddress {
        /// Target [`Location`].
        location: Location,
        /// `true` to exclude `location`, or `false` to restore it.
        add: bool,
        /// Previous label map before exclusion for undo.
        old_labels: BTreeMap<Location, Vec<Label>>,
        /// Previous cross-reference map before exclusion for undo.
        old_cross_refs: BTreeMap<Location, Vec<XRef>>,
    },
    /// Updates `state.user_excluded_addresses` in bulk without triggering per-item re-analysis.
    UpdateUserExcludedAddresses {
        /// Locations inserted into `user_excluded_addresses` (not previously present).
        added: Vec<Location>,
        /// Locations removed from `user_excluded_addresses` (previously present).
        removed: Vec<Location>,
    },
    /// Sets or clears an [`EnumDefinition`] operand annotation at `location`.
    SetEnumUsage {
        /// Target instruction [`Location`].
        location: Location,
        /// Enum name to apply, or `None` to clear.
        new_enum: Option<String>,
        /// Previous enum name at `location` for undo.
        old_enum: Option<String>,
    },
    /// Creates, updates, or deletes a project [`EnumDefinition`].
    SetEnumDefinition {
        /// Unique enum identifier.
        name: String,
        /// Replacement enum definition, or `None` to delete `name`.
        new_definition: Option<EnumDefinition>,
        /// Previous enum definition for undo.
        old_definition: Option<EnumDefinition>,
    },
    /// Sets or clears a Tier 1 per-site operand [`SymbolicOffset`] at `location`.
    ///
    /// Both [`Command::apply`] and [`Command::undo`] normalize any `Some(sym)` with
    /// `sym.offset == 0` to `None` so [`AnnotationManager`](crate::state::AnnotationManager)
    /// prunes empty entries automatically.
    SetOperandOffset {
        /// Referencing instruction or address-table entry [`Location`].
        location: Location,
        /// Replacement per-site operand offset, or `None` to clear.
        new_offset: Option<SymbolicOffset>,
        /// Previous per-site operand offset at `location` for undo.
        old_offset: Option<SymbolicOffset>,
    },
    /// Sets or clears a Tier 2 global target-location [`SymbolicOffset`] at `location`.
    ///
    /// Both [`Command::apply`] and [`Command::undo`] normalize any `Some(sym)` with
    /// `sym.offset == 0` to `None` so [`AnnotationManager`](crate::state::AnnotationManager)
    /// prunes empty entries automatically.
    SetAddressOffset {
        /// Target [`Location`] bound globally to `base +/- offset`.
        location: Location,
        /// Replacement global address offset, or `None` to clear.
        new_offset: Option<SymbolicOffset>,
        /// Previous global address offset at `location` for undo.
        old_offset: Option<SymbolicOffset>,
    },
    /// Adds a validated [`AddressRegion`] to [`AppState::address_map`].
    AddAddressRegion(AddressRegion),
    /// Updates an existing [`AddressRegion`] in [`AppState::address_map`].
    UpdateAddressRegion {
        /// Previous region definition for undo.
        old: AddressRegion,
        /// Replacement region definition.
        new: AddressRegion,
    },
    /// Removes an existing [`AddressRegion`] from [`AppState::address_map`].
    RemoveAddressRegion(AddressRegion),
    /// Pins or clears an explicit [`TargetSpace`] override at referencing site `site`.
    SetTargetRegion {
        /// Referencing instruction or pointer [`Location`].
        site: Location,
        /// New [`TargetSpace`] override, or `None` to clear.
        new_target: Option<TargetSpace>,
        /// Previous [`TargetSpace`] override for undo.
        old_target: Option<TargetSpace>,
    },
    /// Executes a sequence of commands as one atomic undoable action.
    Batch(Vec<Command>),
}

impl Command {
    /// Returns a concise human-readable description of this command for status feedback.
    #[must_use]
    pub fn description(&self) -> String {
        match self {
            Command::SetBlockType {
                range, new_type, ..
            } => {
                let len = range.len();
                let unit = if len == 1 { "byte" } else { "bytes" };
                format!("Set {new_type} ({len} {unit})")
            }
            Command::SetLabel { new_label, .. } => {
                if new_label.as_ref().is_some_and(|v| !v.is_empty()) {
                    "Set Label".to_string()
                } else {
                    "Remove Label".to_string()
                }
            }
            Command::SetAnalysisData { .. } => "Analyze".to_string(),
            Command::SetUserSideComment { new_comment, .. } => {
                if new_comment.is_some() {
                    "Set Side Comment".to_string()
                } else {
                    "Remove Side Comment".to_string()
                }
            }
            Command::SetUserLineComment { new_comment, .. } => {
                if new_comment.is_some() {
                    "Set Line Comment".to_string()
                } else {
                    "Remove Line Comment".to_string()
                }
            }
            Command::ChangeOrigin { new_origin, .. } => {
                format!("Change Origin (${:04X})", new_origin.0)
            }
            Command::SetImmediateFormat { new_format, .. } => {
                if new_format.is_some() {
                    "Set Immediate Format".to_string()
                } else {
                    "Clear Immediate Format".to_string()
                }
            }
            Command::CollapseBlock { .. } => "Collapse Block".to_string(),
            Command::UncollapseBlock { .. } => "Uncollapse Block".to_string(),
            Command::ToggleSplitter { .. } => "Toggle Splitter".to_string(),
            Command::ImportLabels { new_labels, .. } => {
                format!("Import Labels ({})", new_labels.len())
            }
            Command::AddScope { .. } => "Set Scope".to_string(),
            Command::RemoveScope { .. } => "Remove Scope".to_string(),
            Command::SetScopeVars { new_vars, .. } => {
                if new_vars.is_empty() {
                    "Clear Scope Variables".to_string()
                } else {
                    "Set Scope Variables".to_string()
                }
            }
            Command::SetBookmark { new_name, .. } => {
                if new_name.is_some() {
                    "Set Bookmark".to_string()
                } else {
                    "Remove Bookmark".to_string()
                }
            }
            Command::SetUserExcludedAddress { add, .. } => {
                if *add {
                    "Exclude Address".to_string()
                } else {
                    "Restore Address".to_string()
                }
            }
            Command::UpdateUserExcludedAddresses { .. } => "Update Excluded Addresses".to_string(),
            Command::SetEnumUsage { new_enum, .. } => {
                if new_enum.is_some() {
                    "Apply Enum".to_string()
                } else {
                    "Clear Enum".to_string()
                }
            }
            Command::SetEnumDefinition {
                name,
                new_definition,
                ..
            } => {
                if new_definition.is_some() {
                    format!("Edit Enum '{name}'")
                } else {
                    format!("Delete Enum '{name}'")
                }
            }
            Command::SetOperandOffset { new_offset, .. } => {
                if new_offset.is_some_and(|s| s.offset != 0) {
                    "Set Operand Offset".to_string()
                } else {
                    "Clear Operand Offset".to_string()
                }
            }
            Command::SetAddressOffset { new_offset, .. } => {
                if new_offset.is_some_and(|s| s.offset != 0) {
                    "Set Address Offset".to_string()
                } else {
                    "Clear Address Offset".to_string()
                }
            }
            Command::AddAddressRegion(r) => format!("Add Region R{}", r.id.0),
            Command::UpdateAddressRegion { new, .. } => format!("Update Region R{}", new.id.0),
            Command::RemoveAddressRegion(r) => format!("Remove Region R{}", r.id.0),
            Command::SetTargetRegion { new_target, .. } => {
                if new_target.is_some() {
                    "Pin Target Region".to_string()
                } else {
                    "Clear Target Region".to_string()
                }
            }
            Command::Batch(cmds) => match cmds.as_slice() {
                [] => "Batch".to_string(),
                [single] => single.description(),
                [first, rest @ ..] => {
                    format!("{} (+{} more)", first.description(), rest.len())
                }
            },
        }
    }

    /// Applies this command to `state`.
    pub fn apply(&self, state: &mut AppState) {
        match self {
            Command::CollapseBlock { range } => {
                if !state.collapsed_blocks.contains(range) {
                    state.collapsed_blocks.push(*range);
                }
            }
            Command::UncollapseBlock { range } => {
                state.collapsed_blocks.retain(|r| r != range);
            }
            Command::SetBlockType {
                range,
                new_type,
                old_types: _,
            } => {
                let start = range.start;
                let end = range.end.min(state.block_types.len());

                if start < end {
                    state.block_types[start..end].fill(*new_type);
                }
            }
            Command::SetLabel {
                location,
                new_label,
                old_label: _,
            } => {
                if let Some(label) = new_label.as_ref().filter(|v| !v.is_empty()) {
                    state.labels.insert(*location, label.clone());
                } else {
                    state.labels.remove(location);
                }
                if let Location::PreLabel(region_id) = *location {
                    let user_pre = new_label
                        .as_ref()
                        .and_then(|ls| ls.iter().find(|l| l.kind == LabelKind::User))
                        .map(|l| l.name.clone());
                    state.address_map.set_region_pre_label(region_id, user_pre);
                }
            }
            Command::SetAnalysisData {
                labels,
                cross_refs,
                old_labels: _,
                old_cross_refs: _,
            } => {
                state.labels = labels.clone();
                state.cross_refs = cross_refs.clone();
            }
            Command::SetUserSideComment {
                location,
                new_comment,
                old_comment: _,
            } => {
                state
                    .annotations
                    .update(*location, |e| e.user_side_comment.clone_from(new_comment));
            }
            Command::SetUserLineComment {
                location,
                new_comment,
                old_comment: _,
            } => {
                state
                    .annotations
                    .update(*location, |e| e.user_line_comment.clone_from(new_comment));
            }
            Command::ChangeOrigin {
                new_origin,
                old_origin: _,
            } => {
                state.set_origin(*new_origin);
                state.load_system_assets();
            }
            Command::SetImmediateFormat {
                location,
                new_format,
                old_format: _,
            } => {
                state
                    .annotations
                    .update(*location, |e| e.immediate_format = *new_format);
            }
            Command::ToggleSplitter { location } => {
                state.toggle_splitter_at(*location);
            }
            Command::ImportLabels {
                new_labels,
                old_labels: _,
            } => {
                for (loc, label) in new_labels {
                    let labels = state.labels.entry(*loc).or_default();
                    if !labels
                        .iter()
                        .any(|l| l.name == label.name && l.kind == label.kind)
                    {
                        labels.push(label.clone());
                    }
                }
            }
            Command::SetBookmark {
                location,
                new_name,
                old_name: _,
            } => {
                state
                    .annotations
                    .update(*location, |e| e.bookmark.clone_from(new_name));
            }
            Command::SetUserExcludedAddress {
                location,
                add,
                old_labels: _,
                old_cross_refs: _,
            } => {
                if *add {
                    state.user_excluded_addresses.insert(*location);
                } else {
                    state.user_excluded_addresses.remove(location);
                }
                state.load_system_assets();
                if state.settings.auto_analyze {
                    let result = analyzer::analyze(state);
                    state.labels = result.labels;
                    state.cross_refs = result.cross_refs;
                }
                state.disassemble();
            }
            Command::UpdateUserExcludedAddresses { added, removed } => {
                for loc in removed {
                    state.user_excluded_addresses.remove(loc);
                }
                for loc in added {
                    state.user_excluded_addresses.insert(*loc);
                }
                if !added.is_empty() || !removed.is_empty() {
                    state.load_system_assets();
                }
            }
            Command::AddScope {
                start,
                end,
                old_end: _,
            } => {
                state
                    .annotations
                    .update(Location::Offset(*start), |e| e.scope = Some(*end));
            }
            Command::RemoveScope { start, old_end: _ } => {
                state
                    .annotations
                    .update(Location::Offset(*start), |e| e.scope = None);
            }
            Command::SetScopeVars {
                start,
                new_vars,
                old_vars: _,
            } => {
                state.annotations.update(Location::Offset(*start), |e| {
                    e.scope_vars.clone_from(new_vars)
                });
            }
            Command::SetEnumUsage {
                location,
                new_enum,
                old_enum: _,
            } => {
                state
                    .annotations
                    .update(*location, |e| e.enum_usage.clone_from(new_enum));
            }
            Command::SetEnumDefinition {
                name,
                new_definition,
                old_definition: _,
            } => {
                if let Some(def) = new_definition {
                    state.enums.insert(name.clone(), def.clone());
                } else {
                    state.enums.remove(name);
                }
            }
            Command::SetOperandOffset {
                location,
                new_offset,
                old_offset: _,
            } => {
                let normalized = new_offset.filter(|s| s.offset != 0);
                state
                    .annotations
                    .update(*location, |e| e.operand_offset = normalized);
            }
            Command::SetAddressOffset {
                location,
                new_offset,
                old_offset: _,
            } => {
                let normalized = new_offset.filter(|s| s.offset != 0);
                state
                    .annotations
                    .update(*location, |e| e.address_offset = normalized);
            }
            Command::AddAddressRegion(region) => {
                state.address_map.insert_region_sorted(region.clone());
                sync_region_pre_label_in_labels(state, region);
                state.load_system_assets();
            }
            Command::UpdateAddressRegion { old: _, new } => {
                state.address_map.replace_region(new.clone());
                sync_region_pre_label_in_labels(state, new);
                state.load_system_assets();
            }
            Command::RemoveAddressRegion(region) => {
                state.address_map.remove_region(region.id);
                state.labels.remove(&Location::PreLabel(region.id));
                state.load_system_assets();
            }
            Command::SetTargetRegion {
                site,
                new_target,
                old_target: _,
            } => {
                state
                    .annotations
                    .update(*site, |e| e.target_region = *new_target);
            }
            Command::Batch(commands) => {
                for command in commands {
                    command.apply(state);
                }
            }
        }
    }

    /// Reverts this command on `state`.
    pub fn undo(&self, state: &mut AppState) {
        match self {
            Command::SetBlockType {
                range,
                new_type: _,
                old_types,
            } => {
                let start = range.start;
                let end = range.end.min(state.block_types.len());

                if start < end {
                    for (slot, old_type) in state.block_types[start..end].iter_mut().zip(old_types)
                    {
                        *slot = *old_type;
                    }
                }
            }
            Command::SetLabel {
                location,
                new_label: _,
                old_label,
            } => {
                if let Some(label) = old_label.as_ref().filter(|v| !v.is_empty()) {
                    state.labels.insert(*location, label.clone());
                } else {
                    state.labels.remove(location);
                }
                if let Location::PreLabel(region_id) = *location {
                    let user_pre = old_label
                        .as_ref()
                        .and_then(|ls| ls.iter().find(|l| l.kind == LabelKind::User))
                        .map(|l| l.name.clone());
                    state.address_map.set_region_pre_label(region_id, user_pre);
                }
            }
            Command::SetAnalysisData {
                labels: _,
                cross_refs: _,
                old_labels,
                old_cross_refs,
            } => {
                state.labels = old_labels.clone();
                state.cross_refs = old_cross_refs.clone();
            }
            Command::SetUserSideComment {
                location,
                new_comment: _,
                old_comment,
            } => {
                state
                    .annotations
                    .update(*location, |e| e.user_side_comment.clone_from(old_comment));
            }
            Command::SetUserLineComment {
                location,
                new_comment: _,
                old_comment,
            } => {
                state
                    .annotations
                    .update(*location, |e| e.user_line_comment.clone_from(old_comment));
            }
            Command::ChangeOrigin {
                new_origin: _,
                old_origin,
            } => {
                state.set_origin(*old_origin);
                state.load_system_assets();
            }
            Command::SetImmediateFormat {
                location,
                new_format: _,
                old_format,
            } => {
                state
                    .annotations
                    .update(*location, |e| e.immediate_format = *old_format);
            }
            Command::CollapseBlock { range } => {
                state.collapsed_blocks.retain(|r| r != range);
            }
            Command::UncollapseBlock { range } => {
                if !state.collapsed_blocks.contains(range) {
                    state.collapsed_blocks.push(*range);
                }
            }
            Command::ToggleSplitter { location } => {
                state.toggle_splitter_at(*location);
            }
            Command::ImportLabels {
                new_labels,
                old_labels,
            } => {
                let affected_locs: HashSet<Location> = new_labels.iter().map(|(l, _)| *l).collect();
                for loc in affected_locs {
                    if let Some(labels) = old_labels.get(&loc).filter(|v| !v.is_empty()) {
                        state.labels.insert(loc, labels.clone());
                    } else {
                        state.labels.remove(&loc);
                    }
                }
            }
            Command::SetBookmark {
                location,
                new_name: _,
                old_name,
            } => {
                state
                    .annotations
                    .update(*location, |e| e.bookmark.clone_from(old_name));
            }
            Command::SetUserExcludedAddress {
                location,
                add,
                old_labels,
                old_cross_refs,
            } => {
                if *add {
                    state.user_excluded_addresses.remove(location);
                } else {
                    state.user_excluded_addresses.insert(*location);
                }
                state.load_system_assets();
                state.labels = old_labels.clone();
                state.cross_refs = old_cross_refs.clone();
                state.disassemble();
            }
            Command::UpdateUserExcludedAddresses { added, removed } => {
                for loc in added {
                    state.user_excluded_addresses.remove(loc);
                }
                for loc in removed {
                    state.user_excluded_addresses.insert(*loc);
                }
                if !added.is_empty() || !removed.is_empty() {
                    state.load_system_assets();
                }
            }
            Command::AddScope {
                start,
                end: _,
                old_end,
            } => {
                state
                    .annotations
                    .update(Location::Offset(*start), |e| e.scope = *old_end);
            }
            Command::RemoveScope { start, old_end } => {
                state
                    .annotations
                    .update(Location::Offset(*start), |e| e.scope = Some(*old_end));
            }
            Command::SetScopeVars {
                start,
                new_vars: _,
                old_vars,
            } => {
                state.annotations.update(Location::Offset(*start), |e| {
                    e.scope_vars.clone_from(old_vars)
                });
            }
            Command::SetEnumUsage {
                location,
                new_enum: _,
                old_enum,
            } => {
                state
                    .annotations
                    .update(*location, |e| e.enum_usage.clone_from(old_enum));
            }
            Command::SetEnumDefinition {
                name,
                new_definition: _,
                old_definition,
            } => {
                if let Some(def) = old_definition {
                    state.enums.insert(name.clone(), def.clone());
                } else {
                    state.enums.remove(name);
                }
            }
            Command::SetOperandOffset {
                location,
                new_offset: _,
                old_offset,
            } => {
                let normalized = old_offset.filter(|s| s.offset != 0);
                state
                    .annotations
                    .update(*location, |e| e.operand_offset = normalized);
            }
            Command::SetAddressOffset {
                location,
                new_offset: _,
                old_offset,
            } => {
                let normalized = old_offset.filter(|s| s.offset != 0);
                state
                    .annotations
                    .update(*location, |e| e.address_offset = normalized);
            }
            Command::AddAddressRegion(region) => {
                state.address_map.remove_region(region.id);
                state.labels.remove(&Location::PreLabel(region.id));
                state.load_system_assets();
            }
            Command::UpdateAddressRegion { old, new: _ } => {
                state.address_map.replace_region(old.clone());
                sync_region_pre_label_in_labels(state, old);
                state.load_system_assets();
            }
            Command::RemoveAddressRegion(region) => {
                state.address_map.insert_region_sorted(region.clone());
                sync_region_pre_label_in_labels(state, region);
                state.load_system_assets();
            }
            Command::SetTargetRegion {
                site,
                new_target: _,
                old_target,
            } => {
                state
                    .annotations
                    .update(*site, |e| e.target_region = *old_target);
            }
            Command::Batch(commands) => {
                for command in commands.iter().rev() {
                    command.undo(state);
                }
            }
        }
    }
}

/// Synchronizes `state.labels[Location::PreLabel(region.id)]` with `region.pre_label` while
/// preserving any non-`User` (auto-analyzed) labels when `region.pre_label` is `None`.
fn sync_region_pre_label_in_labels(state: &mut AppState, region: &AddressRegion) {
    let pre_loc = Location::PreLabel(region.id);
    if let Some(name) = region.pre_label.as_deref().filter(|s| !s.is_empty()) {
        state.labels.insert(
            pre_loc,
            vec![Label {
                name: name.to_string(),
                label_type: LabelType::UserDefined,
                kind: LabelKind::User,
            }],
        );
    } else if let Some(labels) = state.labels.get_mut(&pre_loc) {
        labels.retain(|l| l.kind != LabelKind::User);
        if labels.is_empty() {
            state.labels.remove(&pre_loc);
        }
    }
}

/// Default maximum number of commands retained in [`UndoStack`].
pub const DEFAULT_MAX_UNDO_DEPTH: usize = 500;

/// Manages the command history buffer and tracks the current undo/redo cursor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndoStack {
    /// Ordered list of applied commands.
    commands: Vec<Command>,
    /// Index of the next command to redo (`0..=commands.len()`).
    pointer: usize,
    /// Maximum number of commands retained in the stack.
    max_depth: usize,
}

impl Default for UndoStack {
    fn default() -> Self {
        Self::new()
    }
}

impl UndoStack {
    /// Creates an empty [`UndoStack`] capped at [`DEFAULT_MAX_UNDO_DEPTH`].
    #[must_use]
    pub fn new() -> Self {
        Self::with_max_depth(DEFAULT_MAX_UNDO_DEPTH)
    }

    /// Creates an empty [`UndoStack`] capped at `max_depth` commands (clamped to at least `1`).
    #[must_use]
    pub fn with_max_depth(max_depth: usize) -> Self {
        Self {
            commands: Vec::new(),
            pointer: 0,
            max_depth: max_depth.max(1),
        }
    }

    /// Appends `command` to the stack, discards any undone commands after `pointer`,
    /// and evicts oldest entries if the stack exceeds `max_depth`.
    ///
    /// Returns the number of oldest commands evicted from the front.
    pub fn push(&mut self, command: Command) -> usize {
        if self.pointer < self.commands.len() {
            self.commands.truncate(self.pointer);
        }
        self.commands.push(command);
        self.pointer += 1;

        if self.commands.len() > self.max_depth {
            let evicted = self.commands.len() - self.max_depth;
            self.commands.drain(..evicted);
            self.pointer = self.pointer.saturating_sub(evicted);
            evicted
        } else {
            0
        }
    }

    /// Reverts the most recent applied command and refreshes the disassembly.
    ///
    /// Returns `Some("Undone: <description>")` when a command is reverted, or `None` when the stack is at index 0.
    pub fn undo(&mut self, state: &mut AppState) -> Option<String> {
        if self.pointer > 0 {
            self.pointer -= 1;
            let command = &self.commands[self.pointer];
            let desc = command.description();
            command.undo(state);
            state.disassemble();
            Some(format!("Undone: {desc}"))
        } else {
            None
        }
    }

    /// Reapplies the next undone command and refreshes the disassembly.
    ///
    /// Returns `Some("Redone: <description>")` when a command is reapplied, or `None` when no undone commands remain.
    pub fn redo(&mut self, state: &mut AppState) -> Option<String> {
        if self.pointer < self.commands.len() {
            let command = &self.commands[self.pointer];
            let desc = command.description();
            command.apply(state);
            self.pointer += 1;
            state.disassemble();
            Some(format!("Redone: {desc}"))
        } else {
            None
        }
    }

    /// Returns `true` when at least one command can be undone.
    #[must_use]
    pub fn can_undo(&self) -> bool {
        self.pointer > 0
    }

    /// Returns `true` when at least one undone command can be redone.
    #[must_use]
    pub fn can_redo(&self) -> bool {
        self.pointer < self.commands.len()
    }

    /// Checks if the command history is completely empty.
    ///
    /// # Returns
    ///
    /// `true` if no commands have been recorded.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.commands.is_empty()
    }

    /// Returns the current position index of the stack pointer.
    ///
    /// # Returns
    ///
    /// `usize` index pointing to the position in the command history.
    #[must_use]
    pub fn pointer(&self) -> usize {
        self.pointer
    }

    /// Returns the slice of currently active (applied, non-undone) commands on the stack.
    #[must_use]
    pub fn active_commands(&self) -> &[Command] {
        &self.commands[..self.pointer]
    }

    /// Removes and returns the top active command if it satisfies `predicate`.
    pub(crate) fn pop_if_matches(
        &mut self,
        predicate: impl FnOnce(&Command) -> bool,
    ) -> Option<Command> {
        if self.pointer > 0 && predicate(&self.commands[self.pointer - 1]) {
            self.pointer -= 1;
            self.commands.truncate(self.pointer + 1);
            self.commands.pop()
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analyzer;
    use crate::state::{Addr, AppState, BlockType, Label, LabelKind, LabelType};
    use std::mem;
    use std::slice;

    #[test]
    fn test_undo_stack_push_undo_redo() {
        let mut app_state = AppState::new();
        app_state.raw_data = vec![0xEA; 10];
        app_state.block_types = vec![BlockType::Code; 10];

        let range = 0..5;
        let old_types = vec![BlockType::Code; 5];
        let command = Command::SetBlockType {
            range,
            new_type: BlockType::DataByte,
            old_types,
        };

        command.apply(&mut app_state);
        app_state.undo_stack.push(command);

        assert_eq!(&app_state.block_types[0..5], &[BlockType::DataByte; 5]);
        assert_eq!(&app_state.block_types[5..10], &[BlockType::Code; 5]);

        let mut stack = mem::take(&mut app_state.undo_stack);
        stack.undo(&mut app_state);
        app_state.undo_stack = stack;

        assert_eq!(&app_state.block_types[0..10], &[BlockType::Code; 10]);

        let mut stack = mem::take(&mut app_state.undo_stack);
        stack.redo(&mut app_state);
        app_state.undo_stack = stack;

        assert_eq!(&app_state.block_types[0..5], &[BlockType::DataByte; 5]);
    }

    #[test]
    fn test_label_undo_redo() {
        let mut app_state = AppState::new();
        let location = Location::Offset(0);

        let label = Label {
            name: "Start".to_string(),
            kind: LabelKind::User,
            label_type: LabelType::UserDefined,
        };
        let command = Command::SetLabel {
            location,
            new_label: Some(vec![label.clone()]),
            old_label: None,
        };

        command.apply(&mut app_state);
        app_state.undo_stack.push(command);

        assert_eq!(
            app_state.labels.get(&location).map(Vec::as_slice),
            Some(slice::from_ref(&label))
        );

        let mut stack = mem::take(&mut app_state.undo_stack);
        stack.undo(&mut app_state);
        app_state.undo_stack = stack;

        assert!(!app_state.labels.contains_key(&location));

        let mut stack = mem::take(&mut app_state.undo_stack);
        stack.redo(&mut app_state);
        app_state.undo_stack = stack;

        assert_eq!(
            app_state.labels.get(&location).map(Vec::as_slice),
            Some(slice::from_ref(&label))
        );
    }

    #[test]
    fn test_dynamic_label_update() {
        let mut app_state = AppState::new();
        app_state.set_origin(Addr(0x1000));
        let data = vec![0x4C, 0x05, 0x10, 0xEA, 0xEA, 0xEA];
        app_state.raw_data = data;
        app_state.block_types = vec![BlockType::Code; 6];

        let result = analyzer::analyze(&app_state);
        app_state.labels = result.labels;
        app_state.cross_refs = result.cross_refs;

        let target_loc = Location::Offset(5);
        assert!(app_state.labels.contains_key(&target_loc));
        assert_eq!(
            app_state
                .cross_refs
                .get(&target_loc)
                .expect("cross-references at $1005 should exist")
                .len(),
            1
        );
        assert_eq!(
            app_state
                .labels
                .get(&target_loc)
                .expect("labels at $1005 should exist")
                .first()
                .expect("at least one label at $1005 should exist")
                .kind,
            LabelKind::Auto
        );

        let range = 0..3;
        let old_types = vec![BlockType::Code; 3];
        let command = Command::SetBlockType {
            range,
            new_type: BlockType::DataByte,
            old_types,
        };

        app_state.apply_block_command_with_analysis(command);

        assert!(!app_state.labels.contains_key(&target_loc));

        app_state.undo_last_command();

        assert!(app_state.labels.contains_key(&target_loc));
        assert_eq!(
            app_state
                .cross_refs
                .get(&target_loc)
                .expect("cross-references at $1005 should exist")
                .len(),
            1
        );
    }

    #[test]
    fn test_user_line_comment_undo_redo() {
        let mut app_state = AppState::new();
        let location = Location::Offset(0);

        let comment = "Line Comment".to_string();
        let command = Command::SetUserLineComment {
            location,
            new_comment: Some(comment.clone()),
            old_comment: None,
        };

        command.apply(&mut app_state);
        app_state.undo_stack.push(command);

        assert_eq!(
            app_state
                .annotations
                .get(location)
                .and_then(|e| e.user_line_comment.as_ref()),
            Some(&comment)
        );

        let mut stack = mem::take(&mut app_state.undo_stack);
        stack.undo(&mut app_state);
        app_state.undo_stack = stack;

        assert!(app_state.annotations.get(location).is_none());

        let mut stack = mem::take(&mut app_state.undo_stack);
        stack.redo(&mut app_state);
        app_state.undo_stack = stack;

        assert_eq!(
            app_state
                .annotations
                .get(location)
                .and_then(|e| e.user_line_comment.as_ref()),
            Some(&comment)
        );
    }

    #[test]
    fn test_import_labels_undo_redo() {
        let mut app_state = AppState::new();
        let loc1 = Location::Offset(0);
        let loc2 = Location::external_base(Addr(0x2000));
        let initial_label = Label {
            name: "Initial".to_string(),
            kind: LabelKind::User,
            label_type: LabelType::UserDefined,
        };
        app_state.labels.insert(loc1, vec![initial_label.clone()]);

        let new_label1 = Label {
            name: "New1".to_string(),
            kind: LabelKind::User,
            label_type: LabelType::UserDefined,
        };
        let new_label2 = Label {
            name: "New2".to_string(),
            kind: LabelKind::User,
            label_type: LabelType::UserDefined,
        };

        let new_labels = vec![(loc1, new_label1), (loc2, new_label2)];

        let mut old_labels = BTreeMap::new();
        old_labels.insert(loc1, vec![initial_label]);
        old_labels.insert(loc2, Vec::new());

        let command = Command::ImportLabels {
            new_labels,
            old_labels,
        };

        command.apply(&mut app_state);
        app_state.undo_stack.push(command);

        let labels_1 = app_state
            .labels
            .get(&loc1)
            .expect("labels at loc1 should exist");
        assert_eq!(labels_1.len(), 2);
        assert!(labels_1.iter().any(|l| l.name == "Initial"));
        assert!(labels_1.iter().any(|l| l.name == "New1"));

        let labels_2 = app_state
            .labels
            .get(&loc2)
            .expect("labels at loc2 should exist");
        assert_eq!(labels_2.len(), 1);
        assert_eq!(labels_2[0].name, "New2");

        let mut stack = mem::take(&mut app_state.undo_stack);
        stack.undo(&mut app_state);
        app_state.undo_stack = stack;

        let labels_1 = app_state
            .labels
            .get(&loc1)
            .expect("labels at loc1 should exist");
        assert_eq!(labels_1.len(), 1);
        assert_eq!(labels_1[0].name, "Initial");

        if let Some(l) = app_state.labels.get(&loc2) {
            assert!(l.is_empty());
        }

        let mut stack = mem::take(&mut app_state.undo_stack);
        stack.redo(&mut app_state);
        app_state.undo_stack = stack;

        let labels_1 = app_state
            .labels
            .get(&loc1)
            .expect("labels at loc1 should exist");
        assert_eq!(labels_1.len(), 2);

        let labels_2 = app_state
            .labels
            .get(&loc2)
            .expect("labels at loc2 should exist");
        assert_eq!(labels_2.len(), 1);
    }

    #[test]
    fn test_set_user_excluded_address_undo_redo() {
        let mut app_state = AppState::new();
        app_state.set_origin(Addr(0x1000));
        let data = vec![0x4C, 0x00, 0xE5];
        app_state.raw_data = data;
        app_state.block_types = vec![BlockType::Code; 3];

        let result = analyzer::analyze(&app_state);
        app_state.labels = result.labels;
        app_state.cross_refs = result.cross_refs;
        app_state.disassemble();

        let ext_e500 = Location::external_base(Addr(0xE500));
        assert!(
            app_state.labels.contains_key(&ext_e500),
            "Label at $E500 should exist before exclusion"
        );
        assert!(
            app_state.user_excluded_addresses.is_empty(),
            "user_excluded_addresses should be empty initially"
        );

        let old_labels = app_state.labels.clone();
        let old_cross_refs = app_state.cross_refs.clone();
        let command = Command::SetUserExcludedAddress {
            location: ext_e500,
            add: true,
            old_labels,
            old_cross_refs,
        };
        command.apply(&mut app_state);
        app_state.undo_stack.push(command);

        assert!(
            app_state.user_excluded_addresses.contains(&ext_e500),
            "user_excluded_addresses should contain $E500 after apply"
        );
        assert!(
            !app_state.labels.contains_key(&ext_e500),
            "Label at $E500 should be gone after exclusion"
        );

        let mut stack = mem::take(&mut app_state.undo_stack);
        stack.undo(&mut app_state);
        app_state.undo_stack = stack;

        assert!(
            !app_state.user_excluded_addresses.contains(&ext_e500),
            "user_excluded_addresses should NOT contain $E500 after undo"
        );
        assert!(
            app_state.labels.contains_key(&ext_e500),
            "Label at $E500 should be restored after undo"
        );

        let mut stack = mem::take(&mut app_state.undo_stack);
        stack.redo(&mut app_state);
        app_state.undo_stack = stack;

        assert!(
            app_state.user_excluded_addresses.contains(&ext_e500),
            "user_excluded_addresses should contain $E500 after redo"
        );
        assert!(
            !app_state.labels.contains_key(&ext_e500),
            "Label at $E500 should be gone after redo"
        );
    }

    #[test]
    fn test_user_excluded_addresses_merged_in_load_system_assets() {
        let mut app_state = AppState::new();
        app_state.set_origin(Addr(0x1000));
        app_state.raw_data = vec![0xEA];
        app_state.block_types = vec![BlockType::Code; 1];

        app_state.settings.exclude_well_known_labels = false;
        app_state
            .user_excluded_addresses
            .insert(Location::external_base(Addr(0xFFD2)));
        app_state.load_system_assets();

        assert!(
            app_state.excluded_addresses.contains(&Addr(0xFFD2)),
            "User-excluded $FFD2 should be in excluded_addresses even when \
             exclude_well_known_labels is off"
        );
    }

    #[test]
    fn test_undo_stack_initial_state() {
        let stack = UndoStack::new();
        assert!(!stack.can_undo());
        assert!(!stack.can_redo());
        assert_eq!(stack.pointer(), 0);
    }

    #[test]
    fn test_undo_stack_can_undo_after_push() {
        let mut stack = UndoStack::new();
        stack.push(Command::ToggleSplitter {
            location: Location::Offset(0),
        });
        assert!(stack.can_undo());
        assert!(!stack.can_redo());
        assert_eq!(stack.pointer(), 1);
    }

    #[test]
    fn test_undo_stack_can_redo_after_undo() {
        let mut stack = UndoStack::new();
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        state.raw_data = vec![0xEA; 256];
        state.block_types = vec![BlockType::Code; 256];
        state.disassemble();

        stack.push(Command::ToggleSplitter {
            location: Location::Offset(0),
        });
        let _ = stack.undo(&mut state);
        assert!(!stack.can_undo());
        assert!(stack.can_redo());
        assert_eq!(stack.pointer(), 0);

        let _ = stack.redo(&mut state);
        assert!(stack.can_undo());
        assert!(!stack.can_redo());
        assert_eq!(stack.pointer(), 1);
    }

    #[test]
    fn test_undo_stack_push_truncates_redo_history() {
        let mut stack = UndoStack::new();
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        state.raw_data = vec![0xEA; 256];
        state.block_types = vec![BlockType::Code; 256];
        state.disassemble();

        stack.push(Command::ToggleSplitter {
            location: Location::Offset(0),
        });
        stack.push(Command::ToggleSplitter {
            location: Location::Offset(16),
        });

        let _ = stack.undo(&mut state);
        assert!(stack.can_redo());

        stack.push(Command::ToggleSplitter {
            location: Location::Offset(32),
        });
        assert!(stack.can_undo());
        assert!(!stack.can_redo());
        assert_eq!(stack.pointer(), 2);
    }

    #[test]
    fn test_set_operand_offset_and_set_address_offset_commands_undo_redo_and_zero_norm() {
        use crate::state::{
            Label, LabelKind, LabelType, OffsetRadix, SymbolicOffset, SymbolicOffsetBase,
        };

        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        // $1000: STA $FC (85 FC), $1002: LDA $1FFF,X (BD FF 1F)
        state.raw_data = vec![0x85, 0xFC, 0xBD, 0xFF, 0x1F];
        state.block_types = vec![BlockType::Code; 5];
        let loc_fb = Location::external_base(Addr(0x00FB));
        let loc_fc = Location::external_base(Addr(0x00FC));
        let loc_2000 = Location::external_base(Addr(0x2000));
        let loc_1002 = Location::Offset(2);
        state.labels.insert(
            loc_fb,
            vec![Label {
                name: "zp_ptr".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::UserDefined,
            }],
        );
        state.labels.insert(
            loc_2000,
            vec![Label {
                name: "table_2000".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::UserDefined,
            }],
        );
        state.disassemble();

        // 1. Apply SetOperandOffset at $1002: None -> Some(table_2000 - 1)
        let op_sym = SymbolicOffset {
            base: SymbolicOffsetBase::Location(loc_2000),
            offset: -1,
            radix: OffsetRadix::Decimal,
        };
        let cmd_op_set = Command::SetOperandOffset {
            location: loc_1002,
            new_offset: Some(op_sym),
            old_offset: None,
        };
        cmd_op_set.apply(&mut state);
        state.undo_stack.push(cmd_op_set);
        state.disassemble();
        assert_eq!(
            state
                .annotations
                .get(loc_1002)
                .and_then(|e| e.operand_offset),
            Some(op_sym)
        );
        let line_1002 = state
            .disassembly
            .iter()
            .find(|l| l.address == Addr(0x1002))
            .expect("disassembly line at $1002 should exist");
        assert_eq!(line_1002.operand, "table_2000 - 1,x");

        // 2. Apply SetOperandOffset with offset == 0 -> normalizes to None and prunes entry
        let cmd_op_zero = Command::SetOperandOffset {
            location: loc_1002,
            new_offset: Some(SymbolicOffset {
                base: SymbolicOffsetBase::Location(Location::external_base(Addr(0x1FFF))),
                offset: 0,
                radix: OffsetRadix::Decimal,
            }),
            old_offset: Some(op_sym),
        };
        cmd_op_zero.apply(&mut state);
        state.undo_stack.push(cmd_op_zero);
        state.disassemble();
        assert!(state.annotations.get(loc_1002).is_none());

        // Undo -> restores Some(table_2000 - 1) and refreshes disassembly
        let mut stack = mem::take(&mut state.undo_stack);
        assert_eq!(
            stack.undo(&mut state).as_deref(),
            Some("Undone: Clear Operand Offset")
        );
        state.undo_stack = stack;
        assert_eq!(
            state
                .annotations
                .get(loc_1002)
                .and_then(|e| e.operand_offset),
            Some(op_sym)
        );
        let line_1002 = state
            .disassembly
            .iter()
            .find(|l| l.address == Addr(0x1002))
            .expect("disassembly line at $1002 should exist");
        assert_eq!(line_1002.operand, "table_2000 - 1,x");

        // Redo -> clears back to None and refreshes disassembly
        let mut stack = mem::take(&mut state.undo_stack);
        assert_eq!(
            stack.redo(&mut state).as_deref(),
            Some("Redone: Clear Operand Offset")
        );
        state.undo_stack = stack;
        assert!(state.annotations.get(loc_1002).is_none());
        let line_1002 = state
            .disassembly
            .iter()
            .find(|l| l.address == Addr(0x1002))
            .expect("disassembly line at $1002 should exist");
        assert_eq!(line_1002.operand, "$1fff,x");

        // 3. Apply SetAddressOffset at $00FC: None -> Some(zp_ptr + 1) -> Some(offset: 0)
        let addr_sym = SymbolicOffset {
            base: SymbolicOffsetBase::Location(loc_fb),
            offset: 1,
            radix: OffsetRadix::Decimal,
        };
        let cmd_addr_set = Command::SetAddressOffset {
            location: loc_fc,
            new_offset: Some(addr_sym),
            old_offset: None,
        };
        cmd_addr_set.apply(&mut state);
        state.undo_stack.push(cmd_addr_set);
        state.disassemble();
        assert_eq!(
            state.annotations.get(loc_fc).and_then(|e| e.address_offset),
            Some(addr_sym)
        );
        let line_1000 = state
            .disassembly
            .iter()
            .find(|l| l.address == Addr(0x1000))
            .expect("disassembly line at $1000 should exist");
        assert_eq!(line_1000.operand, "zp_ptr + 1");

        let cmd_addr_zero = Command::SetAddressOffset {
            location: loc_fc,
            new_offset: Some(SymbolicOffset {
                base: SymbolicOffsetBase::Location(loc_fc),
                offset: 0,
                radix: OffsetRadix::Decimal,
            }),
            old_offset: Some(addr_sym),
        };
        cmd_addr_zero.apply(&mut state);
        state.undo_stack.push(cmd_addr_zero);
        state.disassemble();
        assert!(state.annotations.get(loc_fc).is_none());

        // Undo -> restores Some(zp_ptr + 1) and refreshes disassembly
        let mut stack = mem::take(&mut state.undo_stack);
        assert_eq!(
            stack.undo(&mut state).as_deref(),
            Some("Undone: Clear Address Offset")
        );
        state.undo_stack = stack;
        assert_eq!(
            state.annotations.get(loc_fc).and_then(|e| e.address_offset),
            Some(addr_sym)
        );
        let line_1000 = state
            .disassembly
            .iter()
            .find(|l| l.address == Addr(0x1000))
            .expect("disassembly line at $1000 should exist");
        assert_eq!(line_1000.operand, "zp_ptr + 1");

        // Redo -> clears back to None
        let mut stack = mem::take(&mut state.undo_stack);
        assert_eq!(
            stack.redo(&mut state).as_deref(),
            Some("Redone: Clear Address Offset")
        );
        state.undo_stack = stack;
        assert!(state.annotations.get(loc_fc).is_none());
        let line_1000 = state
            .disassembly
            .iter()
            .find(|l| l.address == Addr(0x1000))
            .expect("disassembly line at $1000 should exist");
        assert_eq!(line_1000.operand, "$fc");
    }

    #[test]
    fn test_command_descriptions() {
        let single_byte = Command::SetBlockType {
            range: 0..1,
            new_type: BlockType::Code,
            old_types: vec![BlockType::Undefined],
        };
        assert_eq!(single_byte.description(), "Set Code (1 byte)");

        let multi_byte = Command::SetBlockType {
            range: 0..12,
            new_type: BlockType::DataByte,
            old_types: vec![BlockType::Undefined; 12],
        };
        assert_eq!(multi_byte.description(), "Set Byte (12 bytes)");

        assert_eq!(
            Command::SetLabel {
                location: Location::Offset(0),
                new_label: Some(vec![Label {
                    name: "start".to_string(),
                    kind: LabelKind::User,
                    label_type: LabelType::Subroutine,
                }]),
                old_label: None,
            }
            .description(),
            "Set Label"
        );
        assert_eq!(
            Command::SetLabel {
                location: Location::Offset(0),
                new_label: None,
                old_label: None,
            }
            .description(),
            "Remove Label"
        );
        assert_eq!(
            Command::ChangeOrigin {
                new_origin: Addr(0xC000),
                old_origin: Addr(0x0801),
            }
            .description(),
            "Change Origin ($C000)"
        );
        assert_eq!(Command::Batch(vec![]).description(), "Batch");
        assert_eq!(
            Command::Batch(vec![single_byte.clone()]).description(),
            "Set Code (1 byte)"
        );
        assert_eq!(
            Command::Batch(vec![single_byte, multi_byte]).description(),
            "Set Code (1 byte) (+1 more)"
        );
    }

    #[test]
    fn test_undo_stack_with_max_depth_evicts_oldest() {
        let mut stack = UndoStack::with_max_depth(3);
        let cmd = |offset: usize| Command::ToggleSplitter {
            location: Location::Offset(offset),
        };

        assert_eq!(stack.push(cmd(0)), 0);
        assert_eq!(stack.push(cmd(1)), 0);
        assert_eq!(stack.push(cmd(2)), 0);
        assert_eq!(stack.pointer(), 3);
        assert_eq!(stack.active_commands().len(), 3);

        // 4th push evicts the oldest command (offset 0) and keeps depth at 3.
        assert_eq!(stack.push(cmd(3)), 1);
        assert_eq!(stack.pointer(), 3);
        assert_eq!(stack.active_commands(), &[cmd(1), cmd(2), cmd(3)]);
    }
}
