//! Sparse, location-keyed annotation storage, symbolic offset bindings, and lexical scope indexing.
//!
//! This module defines [`AddressEntry`] and [`AnnotationManager`] for per-location comments,
//! immediate formats, bookmarks, enums, target-region pins, scopes, and two-tier [`SymbolicOffset`]
//! bindings. [`AnnotationManager`] normalizes empty values to `None` and prunes empty entries
//! from the map. It also maintains `scopes` and `scope_ends` byte-offset indices for `O(log S)`
//! boundary lookups.

use crate::state::address_map::{AddressMap, Location, TargetSpace};
use crate::state::app_state;
use crate::state::types::{Addr, ImmediateFormat, SymbolicOffset};
use serde::{Deserialize, Serialize};
#[cfg(test)]
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashSet};

/// Returns `true` if `s` is `None`, empty (`""`), or contains only ASCII/Unicode whitespace.
fn is_str_none_or_empty(s: Option<&str>) -> bool {
    s.is_none_or(|st| st.trim().is_empty())
}

/// Compact sparse annotation entry that stores user annotations and formatting overrides for a [`Location`].
///
/// [`AnnotationManager::update`] normalizes whitespace-only strings and zero-displacement offsets
/// to `None` and removes empty entries from the map.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddressEntry {
    /// Auto-generated or platform system comment from system assets (not saved in `.regen2000proj` files).
    #[serde(default, skip_serializing)]
    pub system_comment: Option<String>,

    /// User-defined side (inline) comment rendered at the end of a disassembly line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_side_comment: Option<String>,

    /// User-defined full-line banner comment rendered above the instruction at this [`Location`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_line_comment: Option<String>,

    /// Specific [`ImmediateFormat`] override for immediate operand values at this [`Location`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub immediate_format: Option<ImmediateFormat>,

    /// User bookmark title or description attached to this [`Location`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bookmark: Option<String>,

    /// Inclusive end byte offset of the lexical symbol scope (`start_offset..=end_offset`) that starts
    /// at this entry's [`Location::Offset`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<usize>,

    /// Scoped zero-page variable aliases (`$00..=$FF` -> identifier) attached to the lexical
    /// scope starting at this entry's [`Location::Offset`].
    ///
    /// Automatically cleared by [`AddressEntry::normalize`] when [`Self::scope`] is `None`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub scope_vars: BTreeMap<Addr, String>,

    /// Name of the enum definition applied to the operand at this [`Location`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enum_usage: Option<String>,

    /// Tier 1 per-site symbolic offset applied only to the instruction operand or address-table
    /// entry at this [`Location`] (for example, `LDA table - 1,X` or `.byte <(sub_C100 - 1)`).
    ///
    /// For [`BlockType::LoHiAddress`](crate::state::BlockType::LoHiAddress) and
    /// [`BlockType::HiLoAddress`](crate::state::BlockType::HiLoAddress) split tables, canonical
    /// writes attach `operand_offset` to the first-half byte location of each pair.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operand_offset: Option<SymbolicOffset>,

    /// Tier 2 global symbolic offset binding this target [`Location`] to `base +/- offset`
    /// (such as `$00FC` bound to `zp_ptr + 1` or `$0428` bound to `SCREEN_RAM + 40`).
    /// Tier 1 overrides and explicit [`LabelKind::User`](crate::state::LabelKind::User) labels take priority.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address_offset: Option<SymbolicOffset>,

    /// Explicit [`TargetSpace`] pin disambiguating overlapping overlays at this referencing site.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_region: Option<TargetSpace>,
}

impl AddressEntry {
    /// Normalizes empty or whitespace-only comments/enum usages and zero-displacement symbolic offsets to `None`.
    ///
    /// Unnamed bookmarks (`Some("")`) are preserved; whitespace-only bookmark titles normalize to `Some("")`,
    /// while removing a bookmark requires an explicit `None`.
    pub fn normalize(&mut self) {
        if self
            .system_comment
            .as_deref()
            .is_some_and(|s| s.trim().is_empty())
        {
            self.system_comment = None;
        }
        if self
            .user_side_comment
            .as_deref()
            .is_some_and(|s| s.trim().is_empty())
        {
            self.user_side_comment = None;
        }
        if self
            .user_line_comment
            .as_deref()
            .is_some_and(|s| s.trim().is_empty())
        {
            self.user_line_comment = None;
        }
        // Preserve unnamed bookmarks (`Some("")`); normalize whitespace-only titles to `Some("")`.
        // Removing a bookmark requires an explicit `None`.
        if self
            .bookmark
            .as_deref()
            .is_some_and(|s| !s.is_empty() && s.trim().is_empty())
        {
            self.bookmark = Some(String::new());
        }
        if self
            .enum_usage
            .as_deref()
            .is_some_and(|s| s.trim().is_empty())
        {
            self.enum_usage = None;
        }
        // Zero-displacement offsets represent direct symbol lookups (`base + 0 == base`),
        // so prune them to `None` to prevent redundant `+ 0` expressions or orphan map nodes.
        if self.operand_offset.is_some_and(|s| s.offset == 0) {
            self.operand_offset = None;
        }
        if self.address_offset.is_some_and(|s| s.offset == 0) {
            self.address_offset = None;
        }
        if self.scope.is_none() {
            self.scope_vars.clear();
        } else if !self.scope_vars.is_empty() {
            let mut seen_names: HashSet<String> = HashSet::new();
            self.scope_vars.retain(|addr, name| {
                let trimmed = name.trim();
                if addr.0 > 0x00FF
                    || !app_state::is_valid_scope_var_name(trimmed)
                    || !seen_names.insert(trimmed.to_ascii_lowercase())
                {
                    return false;
                }
                if trimmed.len() != name.len() {
                    *name = trimmed.to_string();
                }
                true
            });
        }
    }

    /// Returns `true` if all metadata fields (including `system_comment`) are empty or unset.
    ///
    /// An entry with `bookmark: Some("")` is non-empty because an unnamed bookmark is an active annotation.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        // Intentionally non-`const`: `is_str_none_or_empty` treats unnormalized empty or
        // whitespace-only strings as empty before `normalize()` runs.
        is_str_none_or_empty(self.system_comment.as_deref())
            && is_str_none_or_empty(self.user_side_comment.as_deref())
            && is_str_none_or_empty(self.user_line_comment.as_deref())
            && self.immediate_format.is_none()
            && self.bookmark.is_none()
            && self.scope.is_none()
            && self.scope_vars.is_empty()
            && is_str_none_or_empty(self.enum_usage.as_deref())
            && self.operand_offset.is_none()
            && self.address_offset.is_none()
            && self.target_region.is_none()
    }

    /// Returns `true` if the entry contains user-defined annotations for `.regen2000proj` files.
    ///
    /// Unlike [`AddressEntry::is_empty`], this method excludes `system_comment` because the loader
    /// reloads platform comments from system assets.
    #[must_use]
    pub fn is_persistent(&self) -> bool {
        !is_str_none_or_empty(self.user_side_comment.as_deref())
            || !is_str_none_or_empty(self.user_line_comment.as_deref())
            || self.immediate_format.is_some()
            || self.bookmark.is_some()
            || self.scope.is_some()
            || !self.scope_vars.is_empty()
            || !is_str_none_or_empty(self.enum_usage.as_deref())
            || self.operand_offset.is_some()
            || self.address_offset.is_some()
            || self.target_region.is_some()
    }
}

/// Manager that prunes empty [`BTreeMap`] entries and maintains `O(log S)` indices for lexical scopes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AnnotationManager {
    /// Sparse primary storage of non-empty [`AddressEntry`] records keyed by [`Location`].
    map: BTreeMap<Location, AddressEntry>,
    /// Secondary index mapping each lexical scope's inclusive `start` byte offset to its inclusive `end` byte offset.
    scopes: BTreeMap<usize, usize>,
    /// Secondary index of exclusive scope end byte offsets (`end + 1`) for `O(log S)` boundary checks.
    scope_ends: BTreeSet<usize>,
}

impl serde::Serialize for AnnotationManager {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        use serde::ser::SerializeMap;
        let persistent_entries: Vec<(&Location, &AddressEntry)> = self
            .map
            .iter()
            .filter(|(_, entry)| entry.is_persistent())
            .collect();

        let mut map = serializer.serialize_map(Some(persistent_entries.len()))?;
        for (loc, entry) in persistent_entries {
            map.serialize_entry(loc, entry)?;
        }
        map.end()
    }
}

impl AnnotationManager {
    /// Gets an immutable reference to the [`AddressEntry`] at `location`, if present.
    #[must_use]
    pub fn get(&self, location: Location) -> Option<&AddressEntry> {
        self.map.get(&location)
    }

    /// Mutates an [`AddressEntry`] at `location`, normalizes string fields, removes empty nodes, and updates scope indices.
    pub fn update<F>(&mut self, location: Location, f: F)
    where
        F: FnOnce(&mut AddressEntry),
    {
        use std::collections::btree_map::Entry;
        let (old_scope, new_scope) = match self.map.entry(location) {
            Entry::Occupied(mut entry) => {
                let old_scope = entry.get().scope;
                f(entry.get_mut());
                if matches!(location, Location::External { .. } | Location::PreLabel(_)) {
                    entry.get_mut().scope = None;
                }
                entry.get_mut().normalize();
                let new_scope = entry.get().scope;
                if entry.get().is_empty() {
                    entry.remove();
                }
                (old_scope, new_scope)
            }
            Entry::Vacant(entry) => {
                let mut new_entry = AddressEntry::default();
                f(&mut new_entry);
                if matches!(location, Location::External { .. } | Location::PreLabel(_)) {
                    new_entry.scope = None;
                }
                new_entry.normalize();
                let new_scope = new_entry.scope;
                if !new_entry.is_empty() {
                    entry.insert(new_entry);
                }
                (None, new_scope)
            }
        };

        if let Location::Offset(start_off) = location
            && old_scope != new_scope
        {
            if let Some(end) = new_scope {
                self.scopes.insert(start_off, end);
            } else {
                self.scopes.remove(&start_off);
            }
            // Rebuild `scope_ends` from `self.scopes.values()` rather than calling
            // `self.scope_ends.remove(&(old_end + 1))`: multiple scopes can share the same
            // inclusive end offset, so removing one scope must not delete the shared boundary.
            self.scope_ends = self.scopes.values().map(|e| e.saturating_add(1)).collect();
        }
    }

    /// Adds a lexical scope spanning `[start, end_offset]` after validating that `start` is an
    /// internal [`Location::Offset`], `start_offset <= end_offset < data_len`, and both endpoints
    /// belong to the same [`AddressRegion`](crate::state::AddressRegion) (or Base Space).
    ///
    /// # Errors
    ///
    /// Returns an error message when `start` is [`Location::External`], the range is inverted or
    /// out of bounds, or the scope crosses a region boundary.
    pub fn add_scope(
        &mut self,
        start: Location,
        end_offset: usize,
        address_map: &AddressMap,
        data_len: usize,
    ) -> Result<(), String> {
        let Location::Offset(start_off) = start else {
            return Err("Lexical scopes cannot start at an external address".to_string());
        };
        if start_off > end_offset {
            return Err("Scope start offset must be <= end offset".to_string());
        }
        if end_offset >= data_len {
            return Err("Scope end offset exceeds binary length".to_string());
        }
        if address_map.offset_to_addr(start_off).is_none() {
            return Err("Lexical scope cannot reside in a non-addressable region".to_string());
        }
        if end_offset >= address_map.span_end_at(start_off, data_len) {
            return Err("Lexical scope cannot cross an address region boundary".to_string());
        }
        self.update(start, |e| e.scope = Some(end_offset));
        Ok(())
    }

    /// Rebuilds the secondary `scopes` and `scope_ends` indices from `self.map`.
    fn rebuild_scope_indices(&mut self) {
        self.scopes.clear();
        self.scope_ends.clear();
        for (&loc, entry) in &self.map {
            if let (Location::Offset(start_off), Some(end_off)) = (loc, entry.scope) {
                self.scopes.insert(start_off, end_off);
                self.scope_ends.insert(end_off.saturating_add(1));
            }
        }
    }

    /// Returns an iterator over all non-empty `(Location, &AddressEntry)` pairs in deterministic order.
    pub fn iter(&self) -> impl Iterator<Item = (Location, &AddressEntry)> {
        self.map.iter().map(|(&loc, e)| (loc, e))
    }

    /// Clears all annotations and resets the secondary `scopes` and `scope_ends` indices.
    pub fn clear(&mut self) {
        self.map.clear();
        self.scopes.clear();
        self.scope_ends.clear();
    }

    /// Returns a persistent copy excluding any [`Location::PreLabel`] keys for `.regen2000proj` v2 export.
    #[must_use]
    pub(crate) fn without_pre_labels(&self) -> Self {
        let mut copy = self.clone();
        copy.map
            .retain(|loc, entry| !matches!(loc, Location::PreLabel(_)) && entry.is_persistent());
        copy.rebuild_scope_indices();
        copy
    }

    /// Returns `true` if there are no annotations stored.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// Returns the number of annotated locations.
    #[must_use]
    pub fn len(&self) -> usize {
        self.map.len()
    }

    /// Returns an immutable reference to the indexed [`BTreeMap`] of active lexical scopes,
    /// mapping each scope's inclusive `start` byte offset to its inclusive `end` byte offset.
    #[must_use]
    pub fn scopes(&self) -> &BTreeMap<usize, usize> {
        &self.scopes
    }

    /// Returns an immutable reference to the [`BTreeSet`] of exclusive scope end offsets (`end + 1`).
    ///
    /// Prefer this zero-allocation accessor over [`AnnotationManager::scope_ends`] on hot paths.
    #[must_use]
    pub fn scope_ends_set(&self) -> &BTreeSet<usize> {
        &self.scope_ends
    }

    /// Returns a cloned [`BTreeSet`] of exclusive scope end byte offsets (`end + 1`).
    ///
    /// Prefer [`AnnotationManager::scope_ends_set`] when a borrowed reference suffices.
    #[must_use]
    pub fn scope_ends(&self) -> BTreeSet<usize> {
        self.scope_ends.clone()
    }

    /// Returns `true` if a lexical scope starts at byte `offset` (`O(log S)`).
    #[must_use]
    pub fn is_scope_start(&self, offset: usize) -> bool {
        self.scopes.contains_key(&offset)
    }

    /// Returns `true` if `offset` immediately follows the inclusive end of any lexical scope (`end + 1 == offset`, `O(log S)`).
    #[must_use]
    pub fn is_scope_end(&self, offset: usize) -> bool {
        self.scope_ends.contains(&offset)
    }

    /// Returns the non-empty scoped zero-page variable aliases defined on the scope starting at
    /// `scope_start`, if any.
    #[must_use]
    pub fn scope_vars(&self, scope_start: usize) -> Option<&BTreeMap<Addr, String>> {
        self.map
            .get(&Location::Offset(scope_start))
            .filter(|e| e.scope.is_some() && !e.scope_vars.is_empty())
            .map(|e| &e.scope_vars)
    }

    /// Returns the inclusive start byte offset of the lexical scope containing `offset` (`O(log S)`),
    /// if `offset` lies inside an active scope.
    #[must_use]
    pub fn enclosing_scope_start(&self, offset: usize) -> Option<usize> {
        self.scopes
            .range(..=offset)
            .next_back()
            .and_then(|(&start, &end)| (offset <= end).then_some(start))
    }

    /// Returns the scoped zero-page variable alias for `addr` (`$00..=$FF`) inside the lexical
    /// scope containing `offset`, if any.
    #[must_use]
    pub fn scope_var_for_offset(&self, offset: usize, addr: Addr) -> Option<&str> {
        if addr.0 > 0x00FF {
            return None;
        }
        let start = self.enclosing_scope_start(offset)?;
        self.scope_vars(start)?.get(&addr).map(String::as_str)
    }
}

impl<'de> serde::Deserialize<'de> for AnnotationManager {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Payload {
            Direct(BTreeMap<Location, AddressEntry>),
            Structured(StructuredAnnotations),
        }

        #[derive(Deserialize)]
        struct StructuredAnnotations {
            #[serde(alias = "map")]
            annotations: BTreeMap<Location, AddressEntry>,
        }

        let payload = Payload::deserialize(deserializer)?;
        let raw_map = match payload {
            Payload::Direct(map) => map,
            Payload::Structured(s) => s.annotations,
        };

        let mut manager = AnnotationManager::default();
        for (loc, mut entry) in raw_map {
            if matches!(loc, Location::External { .. }) {
                entry.scope = None;
            }
            entry.normalize();
            if !entry.is_empty() {
                manager.map.insert(loc, entry);
            }
        }
        manager.rebuild_scope_indices();
        Ok(manager)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::address_map::{AddressRegion, RegionId, RegionKind};
    use crate::state::types::{Addr, OffsetRadix, SymbolicOffsetBase};

    #[test]
    fn test_address_entry_normalize() {
        let mut entry = AddressEntry {
            system_comment: Some(String::new()),
            user_side_comment: Some("comment".to_string()),
            user_line_comment: Some(String::new()),
            bookmark: Some(String::new()),
            enum_usage: Some(String::new()),
            ..Default::default()
        };

        entry.normalize();

        assert_eq!(entry.system_comment, None);
        assert_eq!(entry.user_side_comment, Some("comment".to_string()));
        assert_eq!(entry.user_line_comment, None);
        assert_eq!(entry.bookmark, Some(String::new()));
        assert_eq!(entry.enum_usage, None);
        assert!(!entry.is_empty());
    }

    #[test]
    fn test_target_region_is_empty_and_is_persistent_guard() {
        let mut manager = AnnotationManager::default();
        let loc = Location::Offset(0x0020);

        manager.update(loc, |e| {
            e.target_region = Some(TargetSpace::Region(RegionId(1)));
        });

        let entry = manager
            .get(loc)
            .expect("entry with only target_region must not be pruned");
        assert!(!entry.is_empty());
        assert!(entry.is_persistent());

        let json = serde_json::to_string(&manager).expect("AnnotationManager should serialize");
        assert!(json.contains("target_region"));
        let round_tripped: AnnotationManager =
            serde_json::from_str(&json).expect("AnnotationManager should deserialize");
        assert_eq!(
            round_tripped.get(loc).and_then(|e| e.target_region),
            Some(TargetSpace::Region(RegionId(1)))
        );

        manager.update(loc, |e| {
            e.target_region = None;
        });
        assert!(manager.get(loc).is_none());
        assert!(manager.is_empty());
    }

    #[test]
    fn test_scope_byte_offset_and_region_boundary_guards() {
        let data_len = 0x20;
        let r1 = AddressRegion {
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
        };
        let map = AddressMap::try_new(Addr(0x0800), vec![r1], data_len).expect("valid map");
        let mut manager = AnnotationManager::default();

        // Scope ending at the exact last byte of raw_data uses end + 1 without 16-bit wraparound
        manager
            .add_scope(Location::Offset(0x10), data_len - 1, &map, data_len)
            .expect("scope ending at last byte inside region should succeed");
        assert!(manager.is_scope_start(0x10));
        assert!(manager.is_scope_end(data_len));
        assert_eq!(manager.scopes().get(&0x10), Some(&(data_len - 1)));

        // Reject external start
        assert!(
            manager
                .add_scope(Location::external_base(Addr(0xD020)), 0x12, &map, data_len)
                .is_err()
        );

        // Reject scope crossing Base -> Region boundary
        assert!(
            manager
                .add_scope(Location::Offset(0x08), 0x15, &map, data_len)
                .is_err()
        );
    }

    #[test]
    fn test_annotation_manager_update_and_pruning() {
        let mut manager = AnnotationManager::default();
        let loc = Location::Offset(0x0010);

        manager.update(loc, |e| {
            e.user_side_comment = Some("Side comment".to_string());
        });

        assert_eq!(manager.len(), 1);
        assert_eq!(
            manager
                .get(loc)
                .and_then(|e| e.user_side_comment.as_deref()),
            Some("Side comment")
        );

        manager.update(loc, |e| {
            e.user_side_comment = Some(String::new());
        });

        assert_eq!(manager.len(), 0);
        assert!(manager.get(loc).is_none());
    }

    #[test]
    fn test_annotation_manager_scope_index_lifecycle() {
        let mut manager = AnnotationManager::default();
        let start_off = 0x10usize;
        let start = Location::Offset(start_off);

        manager.update(start, |e| {
            e.scope = Some(0x30);
        });
        assert!(manager.is_scope_start(start_off));
        assert!(!manager.is_scope_start(start_off + 1));
        assert!(manager.is_scope_end(0x31));
        assert!(!manager.is_scope_end(0x30));
        assert_eq!(manager.scopes().get(&start_off), Some(&0x30));
        assert!(manager.scope_ends().contains(&0x31));
        assert!(manager.scope_ends_set().contains(&0x31));

        manager.update(start, |e| {
            e.scope = Some(0x40);
        });
        assert!(!manager.is_scope_end(0x31));
        assert!(manager.is_scope_end(0x41));
        assert_eq!(manager.scopes().get(&start_off), Some(&0x40));

        manager.update(start, |e| {
            e.scope = None;
        });
        assert!(!manager.is_scope_start(start_off));
        assert!(!manager.is_scope_end(0x41));
        assert!(manager.scopes().is_empty());
        assert!(manager.scope_ends_set().is_empty());
        assert!(manager.is_empty());
    }

    #[test]
    fn test_annotation_manager_shared_scope_end() {
        let mut manager = AnnotationManager::default();
        let s1 = Location::Offset(0x10);
        let s2 = Location::Offset(0x20);
        let shared_end = 0x50usize;
        let exclusive_end = 0x51usize;

        manager.update(s1, |e| e.scope = Some(shared_end));
        manager.update(s2, |e| e.scope = Some(shared_end));

        assert_eq!(manager.scopes().len(), 2);
        assert!(manager.is_scope_end(exclusive_end));

        manager.update(s1, |e| e.scope = None);
        assert!(!manager.is_scope_start(0x10));
        assert!(manager.is_scope_start(0x20));
        assert!(manager.is_scope_end(exclusive_end));

        manager.update(s2, |e| e.scope = None);
        assert!(!manager.is_scope_start(0x20));
        assert!(!manager.is_scope_end(exclusive_end));
        assert!(manager.scopes().is_empty());
        assert!(manager.scope_ends_set().is_empty());
    }

    #[test]
    fn test_annotation_manager_serde_v2_location_keys() {
        let mut manager = AnnotationManager::default();
        let off_loc = Location::Offset(0x2000);
        let ext_loc = Location::external_base(Addr(0x00FC));
        manager.update(off_loc, |e| {
            e.operand_offset = Some(SymbolicOffset {
                base: SymbolicOffsetBase::Location(Location::external_base(Addr(0xC100))),
                offset: -1,
                radix: OffsetRadix::Decimal,
            });
            e.scope = Some(0x2010);
        });
        manager.update(ext_loc, |e| {
            e.address_offset = Some(SymbolicOffset {
                base: SymbolicOffsetBase::Location(Location::external_base(Addr(0x00FB))),
                offset: 1,
                radix: OffsetRadix::Hex,
            });
        });

        let json = serde_json::to_string(&manager).expect("AnnotationManager should serialize");
        assert!(!json.contains("user_side_comment"));
        let val: Value = serde_json::from_str(&json).expect("serialized JSON value should parse");
        assert!(val["@2000"].get("address_offset").is_none());
        assert!(val["$00fc"].get("operand_offset").is_none());
        let roundtripped: AnnotationManager =
            serde_json::from_str(&json).expect("AnnotationManager should roundtrip");
        assert_eq!(manager, roundtripped);
        assert!(roundtripped.is_scope_start(0x2000));
        assert!(roundtripped.is_scope_end(0x2011));
    }

    #[test]
    fn test_add_scope_rejects_non_addressable_and_cross_region_spans() {
        use crate::state::{AddressMap, AddressRegion, RegionId, RegionKind};

        let map = AddressMap::try_new(
            Addr(0x0800),
            vec![
                AddressRegion {
                    id: RegionId(1),
                    file_start: 8,
                    file_end: 16,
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
                    file_start: 16,
                    file_end: 24,
                    kind: RegionKind::NonAddressable,
                    name: None,
                    pre_label: None,
                    disallow_inward: false,
                    disallow_outward: false,
                },
            ],
            32,
        )
        .expect("valid address map");

        let mut manager = AnnotationManager::default();
        assert!(
            manager
                .add_scope(Location::Offset(16), 20, &map, 32)
                .is_err(),
            "add_scope inside NonAddressable must be rejected"
        );
        assert!(
            manager
                .add_scope(Location::Offset(4), 12, &map, 32)
                .is_err(),
            "add_scope crossing Base->Relocated boundary must be rejected"
        );
        assert!(
            manager
                .add_scope(Location::Offset(10), 18, &map, 32)
                .is_err(),
            "add_scope crossing Relocated->NonAddressable boundary must be rejected"
        );
        manager
            .add_scope(Location::Offset(8), 15, &map, 32)
            .expect("add_scope wholly inside Relocated R1 must succeed");
        assert!(manager.is_scope_start(8));
        assert!(manager.is_scope_end(16));
    }

    #[test]
    fn test_unnamed_bookmark_preserved_across_normalize_and_serde() {
        let entry = AddressEntry {
            bookmark: Some(String::new()),
            ..Default::default()
        };
        assert!(!entry.is_empty());
        assert!(entry.is_persistent());

        let mut manager = AnnotationManager::default();
        let loc = Location::Offset(0x0300);
        manager.update(loc, |e| {
            e.bookmark = Some(String::new());
        });
        assert_eq!(
            manager.get(loc).and_then(|e| e.bookmark.as_deref()),
            Some("")
        );

        let json = serde_json::to_string(&manager).expect("AnnotationManager should serialize");
        let val: Value = serde_json::from_str(&json).expect("serialized JSON should parse");
        assert_eq!(val["@0300"]["bookmark"], Value::String(String::new()));

        let roundtripped: AnnotationManager =
            serde_json::from_str(&json).expect("AnnotationManager should roundtrip");
        assert_eq!(
            roundtripped.get(loc).and_then(|e| e.bookmark.as_deref()),
            Some("")
        );

        let ws_loc = Location::Offset(0x0310);
        manager.update(ws_loc, |e| {
            e.bookmark = Some("   ".to_string());
        });
        assert_eq!(
            manager.get(ws_loc).and_then(|e| e.bookmark.as_deref()),
            Some("")
        );

        manager.update(loc, |e| {
            e.bookmark = None;
        });
        assert!(manager.get(loc).is_none());
    }

    #[test]
    fn test_scope_vars_normalization_pruning_and_json_roundtrip() {
        let mut manager = AnnotationManager::default();
        let loc = Location::Offset(0x0010);

        // Scope vars attached without an active scope are automatically pruned.
        manager.update(loc, |e| {
            e.scope_vars.insert(Addr(0x00FB), "orphan".to_string());
        });
        assert!(manager.get(loc).is_none());

        // With an active scope, valid ZP vars are trimmed and persisted; >$FF or blank dropped.
        manager.update(loc, |e| {
            e.scope = Some(0x0020);
            e.scope_vars.insert(Addr(0x00FB), " src_ptr ".to_string());
            e.scope_vars.insert(Addr(0x00FD), "dst_ptr".to_string());
            e.scope_vars.insert(Addr(0x0100), "not_zp".to_string());
            e.scope_vars.insert(Addr(0x00FE), "   ".to_string());
        });
        assert_eq!(manager.enclosing_scope_start(0x0015), Some(0x0010));
        assert_eq!(manager.enclosing_scope_start(0x0021), None);
        assert_eq!(
            manager.scope_var_for_offset(0x0015, Addr(0x00FB)),
            Some("src_ptr")
        );
        assert_eq!(
            manager.scope_var_for_offset(0x0015, Addr(0x00FD)),
            Some("dst_ptr")
        );
        assert_eq!(manager.scope_var_for_offset(0x0015, Addr(0x0100)), None);
        assert_eq!(manager.scope_var_for_offset(0x0015, Addr(0x00FE)), None);

        let json = serde_json::to_string(&manager).expect("serialize scope_vars");
        assert!(json.contains("scope_vars"), "{json}");
        let roundtripped: AnnotationManager =
            serde_json::from_str(&json).expect("deserialize scope_vars");
        assert_eq!(roundtripped, manager);

        // Removing the scope clears its scope_vars too.
        manager.update(loc, |e| e.scope = None);
        assert!(manager.get(loc).is_none());
    }
}
