//! Address regions, byte-offset-anchored [`Location`] keys, and multi-space target resolution.
//!
//! This module replaces the single-origin `1:1` assumption between file byte offsets and
//! 16-bit 6502 addresses with [`AddressMap`], enabling relocated/pseudo-PC overlays,
//! non-addressable padding spans, copy-loop physical `PreLabel` matching, and isolated
//! cross-CPU external address spaces (such as 1541 floppy drive code).

use crate::state::types::Addr;
use serde::de::Visitor;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use std::collections::BTreeSet;
use std::fmt::{self, Display};
use std::ops::Range;
use std::str::FromStr;
use thiserror::Error;

/// Stable non-zero identifier (`>= 1`) assigned to an explicit [`AddressRegion`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct RegionId(pub u32);

impl RegionId {
    /// Returns `true` when this identifier is non-zero (`>= 1`).
    #[must_use]
    pub const fn is_valid(self) -> bool {
        self.0 >= 1
    }
}

impl Display for RegionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "R{}", self.0)
    }
}

/// Explicit address-space target used for per-site disambiguation and region selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum TargetSpace {
    /// Implicit base physical address space (`base_origin + offset`).
    Base,
    /// Explicit [`AddressRegion`] identified by [`RegionId`].
    Region(RegionId),
}

/// Scope isolating external addresses referenced from `disallow_outward = true` regions
/// from the shared host machine external space.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ExternalSpace {
    /// Shared host machine external space (hardware I/O, KERNAL/BASIC ROM, unmapped RAM).
    Base,
    /// Isolated external space owned by a `disallow_outward = true` region.
    Isolated(RegionId),
}

/// Canonical persistent key replacing bare [`Addr`] across labels, annotations, cross-references,
/// splitters, and excluded addresses.
///
/// Serializes as compact string keys usable in JSON object maps:
/// - `Location::Offset(off)` -> `"@{off:04x}"` (e.g. `"@0fff"`)
/// - `Location::External { addr, space: ExternalSpace::Base }` -> `"${addr:04x}"` (e.g. `"$d020"`)
/// - `Location::External { addr, space: ExternalSpace::Isolated(rid) }` -> `"R{rid}:{addr:04x}"` (e.g. `"R3:1800"`)
/// - `Location::PreLabel(rid)` -> `"P{rid}"` (e.g. `"P1"`, in-memory unified key for region physical pre-labels)
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Location {
    /// Byte offset within `AppState::raw_data` (invariant to origin and region edits).
    Offset(usize),
    /// Address outside `raw_data`, scoped to [`ExternalSpace::Base`] or [`ExternalSpace::Isolated`].
    External {
        /// 16-bit 6502 address outside the loaded binary.
        addr: Addr,
        /// External namespace owning this address.
        space: ExternalSpace,
    },
    /// Physical storage `PreLabel` slot emitted immediately before a region's pseudo-PC directive
    /// (`base_origin + file_start`, non-wrapping).
    ///
    /// Unified in memory inside `AppState::labels` and `AppState::cross_refs`; projected to/from
    /// [`AddressRegion::pre_label`] at `.regen2000proj` v2 save/load boundaries.
    PreLabel(RegionId),
}

impl Location {
    /// Constructs a [`Location::External`] in [`ExternalSpace::Base`].
    #[must_use]
    pub const fn external_base(addr: Addr) -> Self {
        Self::External {
            addr,
            space: ExternalSpace::Base,
        }
    }

    /// Constructs a [`Location::External`] in [`ExternalSpace::Isolated`].
    #[must_use]
    pub const fn external_isolated(addr: Addr, region_id: RegionId) -> Self {
        Self::External {
            addr,
            space: ExternalSpace::Isolated(region_id),
        }
    }

    /// Returns the inner byte offset when this location is [`Location::Offset`].
    #[must_use]
    pub const fn offset(self) -> Option<usize> {
        match self {
            Self::Offset(off) => Some(off),
            Self::External { .. } | Self::PreLabel(_) => None,
        }
    }

    /// Returns the owning [`RegionId`] when this location is [`Location::PreLabel`].
    #[must_use]
    pub const fn pre_label_region(self) -> Option<RegionId> {
        match self {
            Self::PreLabel(rid) => Some(rid),
            Self::Offset(_) | Self::External { .. } => None,
        }
    }

    /// Returns `true` if this location belongs to [`ExternalSpace::Isolated`] for `region_id`.
    #[must_use]
    pub const fn is_isolated_in(self, region_id: RegionId) -> bool {
        matches!(
            self,
            Self::External {
                space: ExternalSpace::Isolated(id),
                ..
            } if id.0 == region_id.0
        )
    }
}

impl Display for Location {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Offset(off) => write!(f, "@{off:04x}"),
            Self::External {
                addr,
                space: ExternalSpace::Base,
            } => write!(f, "${:04x}", addr.0),
            Self::External {
                addr,
                space: ExternalSpace::Isolated(rid),
            } => write!(f, "R{}:{:04x}", rid.0, addr.0),
            Self::PreLabel(rid) => write!(f, "P{}", rid.0),
        }
    }
}

/// Error returned when parsing a serialized [`Location`] key fails.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
#[must_use]
#[error("Invalid location key '{0}' (expected '@<hex>', '$<hex4>', 'R<id>:<hex4>', or 'P<id>')")]
pub struct ParseLocationError(pub String);

impl FromStr for Location {
    type Err = ParseLocationError;

    /// Maps a serialized key (`"@xxxx"`, `"$xxxx"`, `"R<id>:<hex4>"`, or `"P<id>"`) into a [`Location`].
    ///
    /// # Errors
    ///
    /// Returns [`ParseLocationError`] when `s` does not match `"@<hex>"`, `"$<hex4>"`,
    /// `"R<id>:<hex4>"`, or `"P<id>"` (with a positive region ID `>= 1`).
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if let Some(hex) = s.strip_prefix('@') {
            if hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(ParseLocationError(s.to_string()));
            }
            let off =
                usize::from_str_radix(hex, 16).map_err(|_| ParseLocationError(s.to_string()))?;
            return Ok(Self::Offset(off));
        }

        if let Some(hex) = s.strip_prefix('$') {
            if hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(ParseLocationError(s.to_string()));
            }
            let val =
                u16::from_str_radix(hex, 16).map_err(|_| ParseLocationError(s.to_string()))?;
            return Ok(Self::External {
                addr: Addr(val),
                space: ExternalSpace::Base,
            });
        }

        if let Some(rest) = s.strip_prefix('R') {
            let Some((id_str, hex)) = rest.split_once(':') else {
                return Err(ParseLocationError(s.to_string()));
            };
            if id_str.is_empty()
                || !id_str.bytes().all(|b| b.is_ascii_digit())
                || hex.is_empty()
                || !hex.bytes().all(|b| b.is_ascii_hexdigit())
            {
                return Err(ParseLocationError(s.to_string()));
            }
            let id: u32 = id_str
                .parse()
                .map_err(|_| ParseLocationError(s.to_string()))?;
            if id == 0 {
                return Err(ParseLocationError(s.to_string()));
            }
            let val =
                u16::from_str_radix(hex, 16).map_err(|_| ParseLocationError(s.to_string()))?;
            return Ok(Self::External {
                addr: Addr(val),
                space: ExternalSpace::Isolated(RegionId(id)),
            });
        }

        if let Some(id_str) = s.strip_prefix('P') {
            if id_str.is_empty() || !id_str.bytes().all(|b| b.is_ascii_digit()) {
                return Err(ParseLocationError(s.to_string()));
            }
            let id: u32 = id_str
                .parse()
                .map_err(|_| ParseLocationError(s.to_string()))?;
            if id == 0 {
                return Err(ParseLocationError(s.to_string()));
            }
            return Ok(Self::PreLabel(RegionId(id)));
        }

        Err(ParseLocationError(s.to_string()))
    }
}

impl Serialize for Location {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Location {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct LocationVisitor;

        impl Visitor<'_> for LocationVisitor {
            type Value = Location;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a location key ('@xxxx', '$xxxx', 'R<id>:xxxx', or 'P<id>')")
            }

            fn visit_str<E>(self, v: &str) -> Result<Self::Value, E>
            where
                E: de::Error,
            {
                Location::from_str(v).map_err(de::Error::custom)
            }
        }

        deserializer.deserialize_str(LocationVisitor)
    }
}

/// Candidate `(space, offset)` resolution for a 16-bit 6502 address within [`AddressMap`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OffsetCandidate {
    /// Address space owning the candidate byte offset.
    pub space: TargetSpace,
    /// Zero-based file byte offset in `raw_data`.
    pub offset: usize,
}

/// Addressing mode of an explicit [`AddressRegion`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RegionKind {
    /// Relocated code or data executed at `runtime_origin` while stored at `file_start..file_end`.
    Relocated {
        /// 16-bit runtime execution or reference address corresponding to `file_start`.
        runtime_origin: Addr,
    },
    /// Non-addressable padding or header bytes (such as 6502bench `.dis65` `Addr == -2`).
    NonAddressable,
}

/// An explicit contiguous byte span inside `raw_data` with custom addressing and isolation rules.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddressRegion {
    /// Unique non-zero region identifier (`>= 1`).
    pub id: RegionId,
    /// Inclusive start byte offset in `AppState::raw_data`.
    pub file_start: usize,
    /// Exclusive end byte offset in `AppState::raw_data` (`file_start < file_end`).
    pub file_end: usize,
    /// Addressing mode (`Relocated` or `NonAddressable`).
    pub kind: RegionKind,
    /// Optional human-readable label shown in disassembly banners and pickers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Optional symbol emitted at the physical storage site immediately before the pseudo-PC block.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pre_label: Option<String>,
    /// Prevents references outside this region from resolving to addresses inside it.
    #[serde(default)]
    pub disallow_inward: bool,
    /// Prevents references inside this region from resolving to addresses outside it.
    #[serde(default)]
    pub disallow_outward: bool,
}

impl AddressRegion {
    /// Returns the number of bytes covered by this region.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.file_end.saturating_sub(self.file_start)
    }

    /// Returns `true` if `file_start >= file_end`.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.file_start >= self.file_end
    }

    /// Returns `true` if `offset` lies inside `[file_start, file_end)`.
    #[must_use]
    pub const fn contains_offset(&self, offset: usize) -> bool {
        offset >= self.file_start && offset < self.file_end
    }

    /// Returns the `runtime_origin` if this region is [`RegionKind::Relocated`].
    #[must_use]
    pub const fn runtime_origin(&self) -> Option<Addr> {
        match self.kind {
            RegionKind::Relocated { runtime_origin } => Some(runtime_origin),
            RegionKind::NonAddressable => None,
        }
    }

    /// Maps an in-region file byte `offset` to its 16-bit runtime [`Addr`], returning `None`
    /// if `offset` is outside `[file_start, file_end)` or the region is [`RegionKind::NonAddressable`].
    #[must_use]
    pub const fn offset_to_addr(&self, offset: usize) -> Option<Addr> {
        if !self.contains_offset(offset) {
            return None;
        }
        match self.kind {
            RegionKind::Relocated { runtime_origin } => {
                Some(runtime_origin.wrapping_add((offset - self.file_start) as u16))
            }
            RegionKind::NonAddressable => None,
        }
    }

    /// Maps a 16-bit runtime `addr` to its in-region file byte offset, returning `None` if this
    /// region is [`RegionKind::NonAddressable`] or does not cover `addr`.
    #[must_use]
    pub fn addr_to_offset(&self, addr: Addr) -> Option<usize> {
        match self.kind {
            RegionKind::Relocated { runtime_origin } => {
                let delta = usize::from(addr.0).checked_sub(usize::from(runtime_origin.0))?;
                if delta < self.len() {
                    Some(self.file_start + delta)
                } else {
                    None
                }
            }
            RegionKind::NonAddressable => None,
        }
    }

    /// Returns `true` when this region supports a physical storage `PreLabel` — either via an
    /// explicit user-defined `pre_label` or implicitly because it is [`RegionKind::Relocated`].
    #[must_use]
    pub fn supports_pre_label(&self) -> bool {
        self.pre_label.as_deref().is_some_and(|s| !s.is_empty())
            || matches!(self.kind, RegionKind::Relocated { .. })
    }
}

/// Result of resolving a 16-bit operand target through [`AddressMap::resolve_target`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolutionTarget {
    /// Unambiguous byte offset, scoped external address, or physical `PreLabel` location.
    Location(Location),
    /// Multiple non-isolated spaces claim `target_addr` and no [`TargetSpace`] pin is set.
    Ambiguous(Vec<TargetSpace>),
}

/// Errors produced when validating or modifying an [`AddressMap`].
#[derive(Debug, Error, Clone, PartialEq, Eq)]
#[must_use]
#[non_exhaustive]
pub enum AddressMapError {
    /// Region ID was zero (`RegionId` must be `>= 1`).
    #[error("Address region ID must be non-zero")]
    ZeroRegionId,
    /// Two regions share the same [`RegionId`].
    #[error("Duplicate address region ID {0}")]
    DuplicateRegionId(RegionId),
    /// A region has `file_start >= file_end`.
    #[error("Region {id} has invalid empty or inverted span [{file_start}, {file_end})")]
    InvalidSpan {
        /// Offending region ID.
        id: RegionId,
        /// Start byte offset.
        file_start: usize,
        /// End byte offset.
        file_end: usize,
    },
    /// A region extends past `raw_data.len()`.
    #[error("Region {id} end offset {file_end} exceeds binary length {data_len}")]
    OutOfBounds {
        /// Offending region ID.
        id: RegionId,
        /// Region end byte offset.
        file_end: usize,
        /// Loaded binary length.
        data_len: usize,
    },
    /// Regions are unsorted or overlap in file offset space.
    #[error("Regions {prev} and {next} are unsorted or overlap in file offsets")]
    OverlappingRegions {
        /// Earlier region ID.
        prev: RegionId,
        /// Later region ID.
        next: RegionId,
    },
    /// A relocated region wraps past `$FFFF` (`runtime_origin + len > 0x10000`).
    #[error(
        "Region {id} runtime range ${:04X} + {len} bytes wraps past $FFFF",
        runtime_origin.0
    )]
    RuntimeWrapAround {
        /// Offending region ID.
        id: RegionId,
        /// Configured runtime origin.
        runtime_origin: Addr,
        /// Region byte length.
        len: usize,
    },
    /// Region `id` was not found in the map.
    #[error("Address region {0} not found")]
    RegionNotFound(RegionId),
    /// Region `pre_label` is invalid or collides with an existing label or pre-label.
    #[error("{0}")]
    InvalidPreLabel(String),
    /// Toggling `disallow_outward` collided with an existing entry in the destination external space.
    #[error("{0}")]
    MigrationConflict(String),
}

/// Central address-translation and region-isolation engine for a loaded binary.
///
/// Regions are stored sorted by `file_start` and strictly disjoint over half-open byte intervals
/// `[file_start, file_end)`, enabling `O(log R)` offset-to-region and offset-to-address lookups.
///
/// # Examples
///
/// ```
/// use regenerator2000_core::state::{
///     Addr, AddressMap, AddressRegion, Location, RegionId, RegionKind, ResolutionTarget,
/// };
///
/// let region = AddressRegion {
///     id: RegionId(1),
///     file_start: 0x0010,
///     file_end: 0x0020,
///     kind: RegionKind::Relocated {
///         runtime_origin: Addr(0x0334),
///     },
///     name: Some("cassette_stub".to_string()),
///     pre_label: Some("stub_src".to_string()),
///     disallow_inward: false,
///     disallow_outward: false,
/// };
/// let map = AddressMap::try_new(Addr(0x0801), vec![region], 0x0030)
///     .expect("valid non-overlapping address map");
///
/// assert_eq!(map.offset_to_addr(0x0010), Some(Addr(0x0334)));
/// assert_eq!(
///     map.resolve_target(Some(0x0000), Addr(0x0811), None, 0x0030),
///     ResolutionTarget::Location(Location::PreLabel(RegionId(1)))
/// );
/// assert_eq!(
///     map.resolve_target(Some(0x0012), Addr(0x0334), None, 0x0030),
///     ResolutionTarget::Location(Location::Offset(0x0010))
/// );
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AddressMap {
    /// Base load address (`origin`) for bytes not covered by any explicit [`AddressRegion`].
    pub base_origin: Addr,
    /// Strictly ascending, non-overlapping [`AddressRegion`] spans.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    regions: Vec<AddressRegion>,
}

impl AddressMap {
    /// Creates an empty [`AddressMap`] rooted at `base_origin`.
    #[must_use]
    pub const fn new(base_origin: Addr) -> Self {
        Self {
            base_origin,
            regions: Vec::new(),
        }
    }

    /// Creates and validates an [`AddressMap`] from `base_origin` and `regions`, sorting `regions`
    /// by `file_start` before enforcing all structural invariants against `data_len`.
    ///
    /// # Errors
    ///
    /// Returns [`AddressMapError`] if any region has ID `0`, duplicate ID, empty/inverted/OOB span,
    /// overlapping offsets, or 16-bit runtime wrap-around past `$FFFF`.
    pub fn try_new(
        base_origin: Addr,
        mut regions: Vec<AddressRegion>,
        data_len: usize,
    ) -> Result<Self, AddressMapError> {
        regions.sort_by_key(|r| r.file_start);
        let map = Self {
            base_origin,
            regions,
        };
        map.validate(data_len)?;
        Ok(map)
    }

    /// Returns all explicit [`AddressRegion`] entries in ascending `file_start` order.
    #[must_use]
    pub fn regions(&self) -> &[AddressRegion] {
        &self.regions
    }

    /// Returns the next unused monotonic [`RegionId`] (`>= 1`).
    #[must_use]
    pub fn next_region_id(&self) -> RegionId {
        let max_id = self.regions.iter().map(|r| r.id.0).max().unwrap_or(0);
        RegionId(max_id.saturating_add(1).max(1))
    }

    /// Finds the [`AddressRegion`] with `id`, if present.
    #[must_use]
    pub fn region_by_id(&self, id: RegionId) -> Option<&AddressRegion> {
        self.regions.iter().find(|r| r.id == id)
    }

    /// Updates `pre_label` on the [`AddressRegion`] identified by `id`, if present.
    pub(crate) fn set_region_pre_label(&mut self, id: RegionId, pre_label: Option<String>) {
        if let Some(region) = self.regions.iter_mut().find(|r| r.id == id) {
            region.pre_label = pre_label;
        }
    }

    /// Validates all structural invariants of this [`AddressMap`] against `data_len`.
    ///
    /// Enforces:
    /// - All [`RegionId`] values are `>= 1` and unique.
    /// - Each region satisfies `file_start < file_end <= data_len`.
    /// - Regions are strictly sorted by `file_start` and disjoint (`prev.file_end <= next.file_start`).
    /// - Every [`RegionKind::Relocated`] region satisfies `usize::from(runtime_origin.0) + len <= 0x10000`.
    ///
    /// # Errors
    ///
    /// Returns the first violated [`AddressMapError`].
    pub fn validate(&self, data_len: usize) -> Result<(), AddressMapError> {
        let mut seen_ids = BTreeSet::new();
        for (idx, region) in self.regions.iter().enumerate() {
            if !region.id.is_valid() {
                return Err(AddressMapError::ZeroRegionId);
            }
            if !seen_ids.insert(region.id) {
                return Err(AddressMapError::DuplicateRegionId(region.id));
            }
            if region.file_start >= region.file_end {
                return Err(AddressMapError::InvalidSpan {
                    id: region.id,
                    file_start: region.file_start,
                    file_end: region.file_end,
                });
            }
            if region.file_end > data_len {
                return Err(AddressMapError::OutOfBounds {
                    id: region.id,
                    file_end: region.file_end,
                    data_len,
                });
            }
            if let RegionKind::Relocated { runtime_origin } = region.kind
                && usize::from(runtime_origin.0) + region.len() > 0x10000
            {
                return Err(AddressMapError::RuntimeWrapAround {
                    id: region.id,
                    runtime_origin,
                    len: region.len(),
                });
            }
            if idx > 0 {
                let prev = &self.regions[idx - 1];
                if prev.file_start >= region.file_start || prev.file_end > region.file_start {
                    return Err(AddressMapError::OverlappingRegions {
                        prev: prev.id,
                        next: region.id,
                    });
                }
            }
        }
        Ok(())
    }

    /// Returns the [`AddressRegion`] enclosing `offset` in `O(log R)` time, or `None` if `offset`
    /// lies in implicit Base Space.
    #[must_use]
    pub fn region_at_offset(&self, offset: usize) -> Option<&AddressRegion> {
        let idx = self.regions.partition_point(|r| r.file_start <= offset);
        if idx == 0 {
            return None;
        }
        let region = &self.regions[idx - 1];
        if offset < region.file_end {
            Some(region)
        } else {
            None
        }
    }

    /// Returns the [`TargetSpace`] owning `offset` (`O(log R)`).
    #[must_use]
    pub fn space_at_offset(&self, offset: usize) -> TargetSpace {
        self.region_at_offset(offset)
            .map_or(TargetSpace::Base, |r| TargetSpace::Region(r.id))
    }

    /// Returns the half-open `start..end` byte bounds of the contiguous space
    /// (either an explicit [`AddressRegion`] or an unmapped Base Space gap) containing
    /// `offset`, clamped to `data_len`.
    #[must_use]
    pub fn span_bounds_at(&self, offset: usize, data_len: usize) -> Range<usize> {
        if offset >= data_len {
            return data_len..data_len;
        }
        let idx = self.regions.partition_point(|r| r.file_start <= offset);
        if idx > 0 && offset < self.regions[idx - 1].file_end {
            let r = &self.regions[idx - 1];
            return r.file_start..r.file_end.min(data_len);
        }
        let start = if idx > 0 {
            self.regions[idx - 1].file_end
        } else {
            0
        };
        let end = if idx < self.regions.len() {
            self.regions[idx].file_start.min(data_len)
        } else {
            data_len
        };
        start..end
    }

    /// Returns the exclusive end byte offset of the contiguous space containing `offset`,
    /// clamped to `data_len`.
    #[must_use]
    pub fn span_end_at(&self, offset: usize, data_len: usize) -> usize {
        self.span_bounds_at(offset, data_len).end
    }

    /// Computes the physical storage [`Addr`] (`base_origin + offset`) ignoring overlays.
    #[must_use]
    pub const fn physical_addr(&self, offset: usize) -> Addr {
        self.base_origin.wrapping_add(offset as u16)
    }

    /// Computes the physical storage [`Addr`] (`base_origin + offset`) without 16-bit
    /// wraparound past `$FFFF`, returning `None` if `offset` overflows the address space.
    #[must_use]
    pub const fn checked_physical_addr(&self, offset: usize) -> Option<Addr> {
        let max_offset = (u16::MAX - self.base_origin.0) as usize;
        if offset <= max_offset {
            Some(Addr(self.base_origin.0 + offset as u16))
        } else {
            None
        }
    }

    /// Maps `offset` to its effective 16-bit [`Addr`] (`O(log R)`), returning `None` when
    /// `offset` falls inside a [`RegionKind::NonAddressable`] region.
    #[must_use]
    pub fn offset_to_addr(&self, offset: usize) -> Option<Addr> {
        match self.region_at_offset(offset) {
            Some(region) => region.offset_to_addr(offset),
            None => Some(self.physical_addr(offset)),
        }
    }

    /// Maps `addr` to an unmapped Base Space byte offset within `0..data_len.min(0x10000)`,
    /// returning `None` if `addr` falls outside Base Space or its physical offset is claimed by an
    /// [`AddressRegion`].
    #[must_use]
    pub fn base_addr_to_offset(&self, addr: Addr, data_len: usize) -> Option<usize> {
        let off = addr.offset_from(self.base_origin);
        if off < data_len.min(0x10000) && self.region_at_offset(off).is_none() {
            Some(off)
        } else {
            None
        }
    }

    /// Maps a [`Location`] to its 16-bit runtime [`Addr`] (or physical storage [`Addr`] for
    /// [`Location::PreLabel`]), returning `None` if `loc` points into a
    /// [`RegionKind::NonAddressable`] region, references a missing/unsupported `PreLabel`, or
    /// wraps past `$FFFF`.
    #[must_use]
    pub fn location_to_addr(&self, loc: Location) -> Option<Addr> {
        match loc {
            Location::Offset(off) => self.offset_to_addr(off),
            Location::External { addr, .. } => Some(addr),
            Location::PreLabel(rid) => self
                .region_by_id(rid)
                .filter(|r| r.supports_pre_label())
                .and_then(|r| self.checked_physical_addr(r.file_start)),
        }
    }

    /// Fallback helper mapping a 16-bit `addr` to a [`Location`] using Base Space when
    /// `base_origin + offset` lies inside `0..data_len` and outside any explicit [`AddressRegion`]
    /// (otherwise [`ExternalSpace::Base`]).
    #[must_use]
    pub fn addr_to_location_fallback(&self, addr: Addr, data_len: usize) -> Location {
        if let Some(off) = self.base_addr_to_offset(addr, data_len) {
            Location::Offset(off)
        } else {
            Location::External {
                addr,
                space: ExternalSpace::Base,
            }
        }
    }

    /// Collects [`OffsetCandidate`] entries claiming `addr` matching `include_region`.
    fn collect_candidates(
        &self,
        addr: Addr,
        data_len: usize,
        include_region: impl Fn(&AddressRegion) -> bool,
    ) -> Vec<OffsetCandidate> {
        let mut candidates = Vec::new();
        if let Some(off) = self.base_addr_to_offset(addr, data_len) {
            candidates.push(OffsetCandidate {
                space: TargetSpace::Base,
                offset: off,
            });
        }
        for region in &self.regions {
            if include_region(region)
                && let Some(off) = region.addr_to_offset(addr)
            {
                candidates.push(OffsetCandidate {
                    space: TargetSpace::Region(region.id),
                    offset: off,
                });
            }
        }
        candidates
    }

    /// Collects all non-inward-isolated [`OffsetCandidate`] entries claiming `addr`.
    #[must_use]
    pub fn candidates_for_addr(&self, addr: Addr, data_len: usize) -> Vec<OffsetCandidate> {
        self.collect_candidates(addr, data_len, |region| !region.disallow_inward)
    }

    /// Collects all [`OffsetCandidate`] entries eligible for a live VICE PC match.
    ///
    /// Unlike [`Self::candidates_for_addr`], this includes `disallow_inward = true` regions (for
    /// example, C64 code stubs copied to `$0334`) while excluding `disallow_outward = true`
    /// regions (foreign-CPU code such as 1541 drive routines).
    #[must_use]
    pub fn vice_pc_candidates(&self, addr: Addr, data_len: usize) -> Vec<OffsetCandidate> {
        self.collect_candidates(addr, data_len, |region| !region.disallow_outward)
    }

    /// Collects every [`OffsetCandidate`] claiming `addr`, including isolated
    /// `disallow_inward` / `disallow_outward` regions.
    ///
    /// Used by interactive tools and MCP handlers that address a specific region or detect
    /// ambiguous runtime addresses across overlays.
    #[must_use]
    pub fn all_offset_candidates_for_addr(
        &self,
        addr: Addr,
        data_len: usize,
    ) -> Vec<OffsetCandidate> {
        self.collect_candidates(addr, data_len, |_| true)
    }

    /// Resolves a 16-bit operand `target_addr` referenced from `from_offset` using the deterministic
    /// 4-step resolution rules:
    ///
    /// 1. **Same-Region Priority:** If `from_offset` is inside region `R` and `target_addr` lies
    ///    within `R`'s runtime span, resolve directly inside `R`. Otherwise, if `R.disallow_outward`
    ///    is `true`, immediately isolate to [`ExternalSpace::Isolated`]`(R.id)`.
    /// 2. **Explicit Pin:** Honor `pinned_space` (`Base` or `Region(rid)`) when valid and permitted
    ///    by `disallow_inward`.
    /// 3. **Physical `PreLabel` Storage:** If `from_offset` is outside region `R` and
    ///    `target_addr == checked_physical_addr(R.file_start)` for a region with `pre_label.is_some()`,
    ///    return `ResolutionTarget::Location(`[`Location::PreLabel`]`(R.id))`.
    /// 4. **Global Candidate Search:** Search Base Space plus non-`disallow_inward` regions;
    ///    return `Location::Offset` (`1` hit) or `Ambiguous` (`2+` hits). When `0` hits match,
    ///    fall back to [`Location::PreLabel`]`(R.id)` if `from_offset` is outside a
    ///    [`RegionKind::Relocated`] region `R` whose physical start (`base_origin + R.file_start < 0x10000`)
    ///    equals `target_addr` (keeping explicit `pre_label` in Step 3 so runtime overlays beat
    ///    unnamed regions while explicit `pre_label` beats Step 4), otherwise return `External`.
    #[must_use]
    pub fn resolve_target(
        &self,
        from_offset: Option<usize>,
        target_addr: Addr,
        pinned_space: Option<TargetSpace>,
        data_len: usize,
    ) -> ResolutionTarget {
        let from_region = from_offset.and_then(|off| self.region_at_offset(off));

        // 1. Same-Region Priority & Outward Isolation Wall:
        //    Evaluated BEFORE explicit pins or global candidates so internal branches/jumps inside
        //    an overlay always stay within that overlay, and `disallow_outward` regions (such as
        //    peripheral/drive code) immediately isolate out-of-region references from Base Space.
        if let Some(region) = from_region {
            if let Some(target_off) = region.addr_to_offset(target_addr) {
                return ResolutionTarget::Location(Location::Offset(target_off));
            }
            if region.disallow_outward {
                return ResolutionTarget::Location(Location::External {
                    addr: target_addr,
                    space: ExternalSpace::Isolated(region.id),
                });
            }
        }

        // 2. Explicit Per-Site Pin (`TargetSpace::Region` / `TargetSpace::Base`):
        //    Honors user/MCP disambiguation when the target address actually falls in the pinned
        //    space and does not violate `disallow_inward`.
        if let Some(space) = pinned_space {
            match space {
                TargetSpace::Region(rid) => {
                    if let Some(region) = self.region_by_id(rid)
                        && !region.disallow_inward
                        && let Some(off) = region.addr_to_offset(target_addr)
                    {
                        return ResolutionTarget::Location(Location::Offset(off));
                    }
                }
                TargetSpace::Base => {
                    if let Some(off) = self.base_addr_to_offset(target_addr, data_len) {
                        return ResolutionTarget::Location(Location::Offset(off));
                    }
                }
            }
        }

        // 3. Physical PreLabel Storage Check
        for region in &self.regions {
            if from_region.is_none_or(|fr| fr.id != region.id)
                && region
                    .pre_label
                    .as_deref()
                    .is_some_and(|label| !label.is_empty())
                && self.checked_physical_addr(region.file_start) == Some(target_addr)
            {
                return ResolutionTarget::Location(Location::PreLabel(region.id));
            }
        }

        // 4. Global Candidate Search
        let candidates = self.candidates_for_addr(target_addr, data_len);
        match candidates.as_slice() {
            [] => {
                if let Some(region) = self.regions.iter().find(|r| {
                    from_region.is_none_or(|fr| fr.id != r.id)
                        && matches!(r.kind, RegionKind::Relocated { .. })
                        && self.checked_physical_addr(r.file_start) == Some(target_addr)
                }) {
                    ResolutionTarget::Location(Location::PreLabel(region.id))
                } else {
                    ResolutionTarget::Location(Location::External {
                        addr: target_addr,
                        space: ExternalSpace::Base,
                    })
                }
            }
            &[candidate] => ResolutionTarget::Location(Location::Offset(candidate.offset)),
            _ => ResolutionTarget::Ambiguous(candidates.into_iter().map(|c| c.space).collect()),
        }
    }

    /// Inserts `region` into the map in ascending `file_start` order (used by [`Command`](crate::commands::Command)).
    pub(crate) fn insert_region_sorted(&mut self, region: AddressRegion) {
        let idx = self
            .regions
            .partition_point(|r| r.file_start < region.file_start);
        self.regions.insert(idx, region);
    }

    /// Removes the region with `id` and returns it if found.
    pub(crate) fn remove_region(&mut self, id: RegionId) -> Option<AddressRegion> {
        let idx = self.regions.iter().position(|r| r.id == id)?;
        Some(self.regions.remove(idx))
    }

    /// Replaces the region with `region.id` and keeps regions sorted by `file_start`.
    pub(crate) fn replace_region(&mut self, region: AddressRegion) -> Option<AddressRegion> {
        let old = self.remove_region(region.id)?;
        self.insert_region_sorted(region);
        Some(old)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn relocated_region(
        id: u32,
        file_start: usize,
        file_end: usize,
        runtime_origin: u16,
    ) -> AddressRegion {
        AddressRegion {
            id: RegionId(id),
            file_start,
            file_end,
            kind: RegionKind::Relocated {
                runtime_origin: Addr(runtime_origin),
            },
            name: Some(format!("region_{id}")),
            pre_label: None,
            disallow_inward: false,
            disallow_outward: false,
        }
    }

    #[test]
    fn test_location_json_key_roundtrip() {
        let mut map = BTreeMap::new();
        let loc_off = Location::Offset(0x0FFF);
        let loc_ext_base = Location::External {
            addr: Addr(0xD020),
            space: ExternalSpace::Base,
        };
        let loc_ext_iso = Location::External {
            addr: Addr(0x1800),
            space: ExternalSpace::Isolated(RegionId(3)),
        };

        map.insert(loc_off, "offset".to_string());
        map.insert(loc_ext_base, "vic".to_string());
        map.insert(loc_ext_iso, "via".to_string());

        let json = serde_json::to_string(&map).expect("Location map should serialize");
        assert!(json.contains("\"@0fff\":\"offset\""));
        assert!(json.contains("\"$d020\":\"vic\""));
        assert!(json.contains("\"R3:1800\":\"via\""));

        // Verify deterministic order (`Offset` < `External(0x1800)` < `External(0xD020)`).
        let keys: Vec<&Location> = map.keys().collect();
        assert_eq!(keys, vec![&loc_off, &loc_ext_iso, &loc_ext_base]);

        let round_tripped: BTreeMap<Location, String> =
            serde_json::from_str(&json).expect("Location map should deserialize");
        assert_eq!(round_tripped, map);

        // Reject malformed keys.
        for bad in [
            "\"@zzzz\"",
            "\"@\"",
            "\"@+100\"",
            "\"R0:1800\"",
            "\"R:1800\"",
            "\"R1:\"",
            "\"$10000\"",
            "\"$\"",
            "\"1800\"",
            "\"\"",
        ] {
            assert!(
                serde_json::from_str::<Location>(bad).is_err(),
                "Malformed location key {bad} should be rejected"
            );
        }
    }

    #[test]
    fn test_address_map_validation_rejects_invalid_regions() {
        let data_len = 0x2000;

        // 1. RegionId(0) rejected
        assert_eq!(
            AddressMap::try_new(
                Addr(0x0801),
                vec![relocated_region(0, 0x100, 0x110, 0x0334)],
                data_len
            ),
            Err(AddressMapError::ZeroRegionId)
        );

        // 2. Zero-length and inverted spans rejected
        assert!(matches!(
            AddressMap::try_new(
                Addr(0x0801),
                vec![relocated_region(1, 0x100, 0x100, 0x0334)],
                data_len
            ),
            Err(AddressMapError::InvalidSpan { .. })
        ));
        assert!(matches!(
            AddressMap::try_new(
                Addr(0x0801),
                vec![relocated_region(1, 0x120, 0x100, 0x0334)],
                data_len
            ),
            Err(AddressMapError::InvalidSpan { .. })
        ));

        // 3. Out-of-bounds span rejected
        assert!(matches!(
            AddressMap::try_new(
                Addr(0x0801),
                vec![relocated_region(1, 0x1F00, 0x2001, 0x0334)],
                data_len
            ),
            Err(AddressMapError::OutOfBounds { .. })
        ));

        // 4. Overlapping or unsorted regions rejected
        let raw_unsorted = AddressMap {
            base_origin: Addr(0x0801),
            regions: vec![
                relocated_region(1, 0x200, 0x300, 0x0334),
                relocated_region(2, 0x100, 0x180, 0x0400),
            ],
        };
        assert!(matches!(
            raw_unsorted.validate(data_len),
            Err(AddressMapError::OverlappingRegions { .. })
        ));
        assert!(matches!(
            AddressMap::try_new(
                Addr(0x0801),
                vec![
                    relocated_region(1, 0x100, 0x200, 0x0334),
                    relocated_region(2, 0x180, 0x280, 0x0400),
                ],
                data_len
            ),
            Err(AddressMapError::OverlappingRegions { .. })
        ));

        // 5. Duplicate RegionId rejected
        assert!(matches!(
            AddressMap::try_new(
                Addr(0x0801),
                vec![
                    relocated_region(1, 0x100, 0x180, 0x0334),
                    relocated_region(1, 0x180, 0x200, 0x0400),
                ],
                data_len
            ),
            Err(AddressMapError::DuplicateRegionId(RegionId(1)))
        ));

        // 6. 16-bit runtime wrap-around rejected (0xFFF0 + 32 > 0x10000)
        assert!(matches!(
            AddressMap::try_new(
                Addr(0x0801),
                vec![relocated_region(1, 0x100, 0x120, 0xFFF0)],
                data_len
            ),
            Err(AddressMapError::RuntimeWrapAround { .. })
        ));

        // 7. Exact $FFFF boundary passes (0xFFF0 + 16 == 0x10000)
        let ok_map = AddressMap::try_new(
            Addr(0x0801),
            vec![relocated_region(1, 0x100, 0x110, 0xFFF0)],
            data_len,
        )
        .expect("0xFFF0 + 16 == 0x10000 should be valid");
        assert_eq!(ok_map.offset_to_addr(0x10F), Some(Addr(0xFFFF)));
    }

    #[test]
    fn test_address_map_4_step_resolve_target() {
        let data_len = 0x12A0;
        let mut r1 = relocated_region(1, 0x0FFF, 0x107F, 0x0334);
        r1.pre_label = Some("irq_stub_src".to_string());
        let r2 = relocated_region(2, 0x107F, 0x10FF, 0x0334);
        let mut r3 = relocated_region(3, 0x10FF, 0x127F, 0x0500);
        r3.pre_label = Some("drive_code_src".to_string());
        r3.disallow_inward = true;
        r3.disallow_outward = true;
        let r4 = AddressRegion {
            id: RegionId(4),
            file_start: 0x127F,
            file_end: 0x12A0,
            kind: RegionKind::NonAddressable,
            name: Some("padding".to_string()),
            pre_label: None,
            disallow_inward: false,
            disallow_outward: false,
        };

        let mut map = AddressMap::try_new(Addr(0x0801), vec![r1, r2, r3, r4], data_len)
            .expect("canonical 4-part layout should validate");

        // Step 1a: Same-region internal reference inside R1 resolves directly without colliding with R2
        assert_eq!(
            map.resolve_target(Some(0x1000), Addr(0x034A), None, data_len),
            ResolutionTarget::Location(Location::Offset(0x0FFF + 0x16))
        );

        // Step 1b: disallow_outward wall inside R3 isolates $1800 and $0820 into ExternalSpace::Isolated(R3)
        assert_eq!(
            map.resolve_target(Some(0x1100), Addr(0x1800), None, data_len),
            ResolutionTarget::Location(Location::external_isolated(Addr(0x1800), RegionId(3)))
        );
        assert_eq!(
            map.resolve_target(Some(0x1100), Addr(0x0820), None, data_len),
            ResolutionTarget::Location(Location::external_isolated(Addr(0x0820), RegionId(3)))
        );

        // Step 2: Explicit pin to R2 resolves to R2; invalid pin to disallow_inward R3 is ignored
        assert_eq!(
            map.resolve_target(
                Some(0x0020),
                Addr(0x0334),
                Some(TargetSpace::Region(RegionId(2))),
                data_len
            ),
            ResolutionTarget::Location(Location::Offset(0x107F))
        );
        assert_eq!(
            map.resolve_target(
                Some(0x0020),
                Addr(0x0334),
                Some(TargetSpace::Region(RegionId(3))),
                data_len
            ),
            ResolutionTarget::Ambiguous(vec![
                TargetSpace::Region(RegionId(1)),
                TargetSpace::Region(RegionId(2)),
            ])
        );
        assert_eq!(
            map.resolve_target(
                Some(0x0020),
                Addr(0x0820),
                Some(TargetSpace::Base),
                data_len
            ),
            ResolutionTarget::Location(Location::Offset(0x001F))
        );

        // Step 3: Physical PreLabel storage match at $1800 (`0x0801 + 0x0FFF`)
        assert_eq!(
            map.resolve_target(Some(0x001F), Addr(0x1800), None, data_len),
            ResolutionTarget::Location(Location::PreLabel(RegionId(1)))
        );

        // Step 4: Global candidates & ambiguity
        assert_eq!(
            map.resolve_target(Some(0x0020), Addr(0x0334), None, data_len),
            ResolutionTarget::Ambiguous(vec![
                TargetSpace::Region(RegionId(1)),
                TargetSpace::Region(RegionId(2)),
            ])
        );
        assert_eq!(
            map.resolve_target(Some(0x0020), Addr(0xD020), None, data_len),
            ResolutionTarget::Location(Location::external_base(Addr(0xD020)))
        );

        // Clear R1.pre_label and mark R2.disallow_inward = true
        let mut r1_no_pre = map.region_by_id(RegionId(1)).expect("R1").clone();
        r1_no_pre.pre_label = None;
        map.replace_region(r1_no_pre);

        let mut r2_iso = map.region_by_id(RegionId(2)).expect("R2").clone();
        r2_iso.disallow_inward = true;
        map.replace_region(r2_iso);

        // R1 is Relocated and $1800 has no runtime candidate, so Step 4 implicitly resolves to Location::PreLabel(R1).
        assert_eq!(
            map.resolve_target(Some(0x001F), Addr(0x1800), None, data_len),
            ResolutionTarget::Location(Location::PreLabel(RegionId(1))),
            "unclaimed physical start of Relocated R1 should implicitly resolve to Location::PreLabel(R1)"
        );
        // Self-reference from inside R1 to its own physical start ($1800) must NOT resolve to PreLabel(R1).
        assert_eq!(
            map.resolve_target(Some(0x1000), Addr(0x1800), None, data_len),
            ResolutionTarget::Location(Location::external_base(Addr(0x1800))),
            "self-reference inside R1 to its own physical start should stay External"
        );
        // NonAddressable region R4 (phys $1A80) with pre_label: None stays External.
        assert_eq!(
            map.resolve_target(Some(0x001F), Addr(0x1A80), None, data_len),
            ResolutionTarget::Location(Location::external_base(Addr(0x1A80))),
            "NonAddressable R4 without explicit pre_label should stay External"
        );
        assert_eq!(
            map.resolve_target(Some(0x0020), Addr(0x0334), None, data_len),
            ResolutionTarget::Location(Location::Offset(0x0FFF)),
            "R1 runtime reference to $0334 should resolve to R1 end offset"
        );

        // Runtime overlay claiming $1800 beats implicit (pre_label: None) PreLabel(R1) in Step 4,
        // whereas explicit pre_label wins in Step 3.
        let mut r2_claim_1800 = map.region_by_id(RegionId(2)).expect("R2").clone();
        r2_claim_1800.kind = RegionKind::Relocated {
            runtime_origin: Addr(0x1800),
        };
        r2_claim_1800.disallow_inward = false;
        map.replace_region(r2_claim_1800);
        assert_eq!(
            map.resolve_target(Some(0x001F), Addr(0x1800), None, data_len),
            ResolutionTarget::Location(Location::Offset(0x107F)),
            "runtime overlay claiming $1800 should beat implicit PreLabel(R1) in Step 4"
        );
        let mut r1_with_pre = map.region_by_id(RegionId(1)).expect("R1").clone();
        r1_with_pre.pre_label = Some("stub_src".to_string());
        map.replace_region(r1_with_pre);
        assert_eq!(
            map.resolve_target(Some(0x001F), Addr(0x1800), None, data_len),
            ResolutionTarget::Location(Location::PreLabel(RegionId(1))),
            "explicit pre_label on R1 should win over runtime overlay in Step 3"
        );
    }

    #[test]
    fn test_address_map_non_addressable_queries() {
        let data_len = 0x100;
        let na = AddressRegion {
            id: RegionId(1),
            file_start: 0x0080,
            file_end: 0x00A0,
            kind: RegionKind::NonAddressable,
            name: Some("pad".to_string()),
            pre_label: None,
            disallow_inward: false,
            disallow_outward: false,
        };
        let map = AddressMap::try_new(Addr(0x0800), vec![na], data_len)
            .expect("NonAddressable region should validate");

        assert_eq!(map.offset_to_addr(0x007F), Some(Addr(0x087F)));
        assert_eq!(map.offset_to_addr(0x0080), None);
        assert_eq!(map.offset_to_addr(0x009F), None);
        assert_eq!(map.offset_to_addr(0x00A0), Some(Addr(0x08A0)));
        assert_eq!(map.physical_addr(0x0080), Addr(0x0880));
        assert!(map.candidates_for_addr(Addr(0x0880), data_len).is_empty());
    }

    #[test]
    fn test_vice_pc_candidates_excludes_disallow_outward_keeps_disallow_inward() {
        let data_len = 0x100;
        let stub = AddressRegion {
            id: RegionId(1),
            file_start: 0x0020,
            file_end: 0x0040,
            kind: RegionKind::Relocated {
                runtime_origin: Addr(0x0334),
            },
            name: Some("stub".to_string()),
            pre_label: None,
            disallow_inward: true,
            disallow_outward: false,
        };
        let drive = AddressRegion {
            id: RegionId(2),
            file_start: 0x0040,
            file_end: 0x0060,
            kind: RegionKind::Relocated {
                runtime_origin: Addr(0x0334),
            },
            name: Some("1541".to_string()),
            pre_label: None,
            disallow_inward: true,
            disallow_outward: true,
        };
        let map = AddressMap::try_new(Addr(0x0800), vec![stub, drive], data_len)
            .expect("regions should validate");

        let candidates = map.vice_pc_candidates(Addr(0x0334), data_len);
        assert_eq!(
            candidates,
            vec![OffsetCandidate {
                space: TargetSpace::Region(RegionId(1)),
                offset: 0x0020,
            }]
        );
    }

    #[test]
    fn test_wrapped_physical_region_start_disables_pre_label_resolution() {
        use crate::state::types::{OffsetRadix, SymbolicOffset, SymbolicOffsetBase};

        let data_len = 20;
        for pre_label in [None, Some("copy_src".to_string())] {
            let region = AddressRegion {
                id: RegionId(1),
                file_start: 16,
                file_end: 20,
                kind: RegionKind::Relocated {
                    runtime_origin: Addr(0x0334),
                },
                name: Some("wrapped".to_string()),
                pre_label: pre_label.clone(),
                disallow_inward: false,
                disallow_outward: false,
            };
            let map = AddressMap::try_new(Addr(0xFFF0), vec![region], data_len)
                .expect("wrapped physical region should still construct AddressMap");

            // 0xFFF0 + 16 = 0x10000 wraps past $FFFF -> checked_physical_addr must reject it.
            assert_eq!(
                map.checked_physical_addr(16),
                None,
                "physical start >= 0x10000 must return None (pre_label={pre_label:?})"
            );
            assert_eq!(
                map.location_to_addr(Location::PreLabel(RegionId(1))),
                None,
                "location_to_addr(PreLabel) must reject wrapped physical start (pre_label={pre_label:?})"
            );
            let sym = SymbolicOffset {
                base: SymbolicOffsetBase::PreLabel(RegionId(1)),
                offset: 1,
                radix: OffsetRadix::Decimal,
            };
            assert_eq!(
                sym.base_addr(&map),
                None,
                "SymbolicOffset::base_addr for PreLabel must reject wrapped physical start (pre_label={pre_label:?})"
            );
            assert_eq!(
                map.resolve_target(Some(0), Addr(0x0000), None, data_len),
                ResolutionTarget::Location(Location::external_base(Addr(0x0000))),
                "resolve_target must fall back to External when physical start wraps (pre_label={pre_label:?})"
            );
        }
    }
}
