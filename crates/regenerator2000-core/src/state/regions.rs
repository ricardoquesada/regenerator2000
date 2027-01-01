//! Explicit [`AddressRegion`] lifecycle management, validation, and isolation migration on [`AppState`].
//!
//! Handles adding, updating, and removing [`AddressRegion`] overlays, splitting straddling
//! lexical scopes and collapsed blocks at region boundaries, validating `target_region` pins and
//! region `pre_label`s, and migrating or pruning [`ExternalSpace::Isolated`] state when
//! `disallow_outward` toggles or a region is removed.

use super::address_map::{
    AddressMap, AddressMapError, AddressRegion, ExternalSpace, Location, RegionId, RegionKind,
    TargetSpace,
};
use super::annotations::AddressEntry;
use super::app_state::AppState;
use super::project::Label;
use super::types::{Addr, LabelKind, LabelType, SymbolicOffset, SymbolicOffsetBase};
use crate::commands::Command;
use crate::disassembler::symbols;
use crate::error::CoreError;
use std::collections::{BTreeMap, BTreeSet};

/// Controls which region references are pruned when updating or removing an [`AddressRegion`].
#[derive(Debug, Clone, Copy)]
struct RegionPruneFlags {
    pre_label: bool,
    target_pin: bool,
    isolated: bool,
}

impl AppState {
    /// Validates whether `site` may be pinned to `target` without violating region isolation or
    /// addressability.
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

    /// Appends [`Command`]s that clip or split any straddling scopes and collapsed blocks at
    /// `[r_start, r_end)`, and removes or omits scope segments falling inside
    /// [`RegionKind::NonAddressable`].
    fn append_boundary_split_commands(
        &self,
        r_start: usize,
        r_end: usize,
        new_kind: RegionKind,
        cmds: &mut Vec<Command>,
    ) {
        let is_na = new_kind == RegionKind::NonAddressable;
        let in_new_region = |s: usize, e: usize| s >= r_start && e < r_end;
        let mut scheduled_inserts: BTreeMap<usize, (usize, BTreeMap<Addr, String>)> =
            BTreeMap::new();

        for (&s, &e) in self.annotations.scopes() {
            let parts = Self::partition_inclusive_range(s, e, r_start, r_end);
            if parts.len() <= 1 {
                if is_na && in_new_region(s, e) {
                    if let Some(old_vars) = self.annotations.scope_vars(s).cloned() {
                        cmds.push(Command::SetScopeVars {
                            start: s,
                            new_vars: BTreeMap::new(),
                            old_vars,
                        });
                    }
                    cmds.push(Command::RemoveScope {
                        start: s,
                        old_end: e,
                    });
                }
                continue;
            }

            let orig_vars = self.annotations.scope_vars(s).cloned().unwrap_or_default();
            if is_na && in_new_region(parts[0].0, parts[0].1) {
                if !orig_vars.is_empty() {
                    cmds.push(Command::SetScopeVars {
                        start: s,
                        new_vars: BTreeMap::new(),
                        old_vars: orig_vars.clone(),
                    });
                }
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
                        .and_modify(|(prev_e, prev_vars)| {
                            *prev_e = (*prev_e).max(sub_e);
                            if prev_vars.is_empty() && !orig_vars.is_empty() {
                                *prev_vars = orig_vars.clone();
                            }
                        })
                        .or_insert_with(|| (sub_e, orig_vars.clone()));
                }
            }
        }

        for (sub_s, (sub_e, sub_vars)) in scheduled_inserts {
            cmds.push(Command::AddScope {
                start: sub_s,
                end: sub_e,
                old_end: None,
            });
            if !sub_vars.is_empty() {
                cmds.push(Command::SetScopeVars {
                    start: sub_s,
                    new_vars: sub_vars,
                    old_vars: BTreeMap::new(),
                });
            }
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
        if region.kind == RegionKind::NonAddressable {
            region.disallow_inward = false;
            region.disallow_outward = false;
        }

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

    #[must_use]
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
}

#[cfg(test)]
mod tests {
    use super::super::address_map::RegionKind;
    use super::super::types::{
        BlockType, ImmediateFormat, LabelLocality, OffsetRadix, System, XRef, XRefKind,
    };
    use super::*;

    #[test]
    fn test_create_add_region_command_splits_straddling_scopes_and_collapsed_blocks() {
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
    fn test_disallow_outward_true_to_false_migrates_exclusions_and_symbolic_offsets_and_undoes() {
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
    fn test_update_region_excludes_system_labels_prunes_dangling_and_migrates_new_bounds() {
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
        assert_eq!(
            state
                .annotations
                .get(Location::Offset(4))
                .and_then(|e| e.target_region),
            Some(TargetSpace::Region(RegionId(1)))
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
}
