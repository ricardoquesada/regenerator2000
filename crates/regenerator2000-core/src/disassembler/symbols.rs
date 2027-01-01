//! Symbol precedence resolution, two-tier [`SymbolicOffset`] formatting, lexical scope mapping,
//! and operand target extraction.
//!
//! This module resolves the highest-priority [`Label`] or relational [`SymbolicOffset`] expression
//! for an effective 6502 address across five strict precedence tiers:
//!
//! 1. **Tier 1 (`operand_offset` on `site_loc`)**: Per-instruction or per-table-entry override
//!    (such as `LDA table - 1,X` or `.byte <(sub_C100 - 1)`).
//! 2. **Explicit [`LabelKind::User`] at `effective_loc`**: User labels take priority when a
//!    hand-edited project defines both a user label and a Tier 2 offset.
//! 3. **Tier 2 (`address_offset` on `effective_loc`)**: Global pointer high-byte or struct-field
//!    binding (such as `$00FC` formatted as `zp_ptr + 1` or `$0428` formatted as `SCREEN_RAM + 40`).
//! 4. **[`LabelKind::System`] at `effective_loc`**: Platform ROM or hardware symbol.
//! 5. **[`LabelKind::Auto`] at `effective_loc`**: Analyzer-generated symbol (`s_`, `j_`, `f_`, `zpa_`).
//!
//! It also maps lexical symbol scopes, applies target-assembler local label prefixes, and extracts
//! referenced addresses from decoded MOS 6502/6510 opcodes.

use crate::cpu::Opcode;
use crate::disassembler::context::DisassemblyContext;
use crate::disassembler::formatter::Formatter;
use crate::state::{
    Addr, AddressMap, AnnotationManager, DocumentSettings, Label, LabelKind, LabelType, Location,
    OffsetAddressing, OffsetParentheses, RegionId, ResolutionTarget, SymbolicOffset,
};
use std::collections::BTreeMap;

/// Stored scope interval end byte offset and label name in [`ScopeNameMap`].
#[derive(Debug, Clone)]
struct ScopeEntry {
    end: usize,
    name: String,
}

/// Sparse map of non-overlapping lexical scope byte-offset intervals `[start, end]` to scope names.
///
/// Keyed by byte offset (`usize`) rather than [`Addr`] so scopes inside overlapping relocated
/// overlays never bleed into one another. Stores one `ScopeEntry` per scope (`O(S)` space) and
/// resolves enclosing scope names in `O(log S)` time without per-byte `String` allocations.
#[derive(Debug, Clone, Default)]
pub struct ScopeNameMap(BTreeMap<usize, ScopeEntry>);

impl ScopeNameMap {
    /// Inserts an inclusive lexical scope byte-offset range `start..=end` with `name`.
    pub fn insert_range(&mut self, start: usize, end: usize, name: String) {
        self.0.insert(start, ScopeEntry { end, name });
    }

    /// Returns the enclosing scope name for byte `offset` in `O(log S)` time, if `offset` lies in a scope.
    #[must_use]
    pub fn get(&self, offset: usize) -> Option<&str> {
        self.0
            .range(..=offset)
            .next_back()
            .and_then(|(_, entry)| (offset <= entry.end).then_some(entry.name.as_str()))
    }

    /// Returns `true` if the map contains no lexical scopes.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// Prepends `local_prefix` to `name` when `label_type` is [`LabelType::LocalUserDefined`]
/// and `name` does not already start with `local_prefix`.
#[must_use]
pub(crate) fn apply_local_prefix(
    name: &str,
    label_type: LabelType,
    local_prefix: Option<&str>,
) -> String {
    if label_type == LabelType::LocalUserDefined
        && let Some(p) = local_prefix
        && !name.starts_with(p)
    {
        format!("{p}{name}")
    } else {
        name.to_string()
    }
}

/// Resolves the single label with the highest priority at an address.
///
/// Precedence order:
///
/// 1. [`LabelKind::User`]
/// 2. [`LabelKind::System`]
/// 3. [`LabelKind::Auto`]
///
/// When two labels have the same [`LabelKind`], the alphabetically smaller name wins.
#[must_use]
pub fn resolve_label<'a>(
    labels: &'a [Label],
    _address: u16,
    _settings: &DocumentSettings,
) -> Option<&'a Label> {
    labels.iter().min_by_key(|label| {
        let rank = match label.kind {
            LabelKind::User => 0u8,
            LabelKind::System => 1,
            LabelKind::Auto => 2,
        };
        (rank, &label.name)
    })
}

/// Resolves the effective physical storage `PreLabel` name for `region_id`, preferring an
/// explicit user [`AddressRegion::pre_label`](crate::state::AddressRegion::pre_label) or `User`
/// label at [`Location::PreLabel`] over an analyzer-generated `Auto` entry.
#[must_use]
pub(crate) fn resolve_pre_label_name<'a>(
    address_map: &'a AddressMap,
    labels: &'a BTreeMap<Location, Vec<Label>>,
    region_id: RegionId,
) -> Option<&'a str> {
    if let Some(region_labels) = labels.get(&Location::PreLabel(region_id)) {
        if let Some(user_label) = region_labels.iter().find(|l| l.kind == LabelKind::User) {
            return Some(user_label.name.as_str());
        }
        if let Some(fallback_user) = address_map
            .region_by_id(region_id)
            .and_then(|r| r.pre_label.as_deref())
            .filter(|s| !s.is_empty())
        {
            return Some(fallback_user);
        }
        if let Some(first) = region_labels.first() {
            return Some(first.name.as_str());
        }
    }
    address_map
        .region_by_id(region_id)
        .and_then(|r| r.pre_label.as_deref())
        .filter(|s| !s.is_empty())
}

/// Resolves the symbol name for `location` across local labels, prefixes, and lexical scopes.
#[must_use]
#[allow(clippy::too_many_arguments)]
pub fn resolve_label_name(
    location: Location,
    labels: &BTreeMap<Location, Vec<Label>>,
    address_map: &AddressMap,
    settings: &DocumentSettings,
    local_label_names: Option<&BTreeMap<Location, String>>,
    label_scope_names: Option<&ScopeNameMap>,
    current_scope_name: Option<&str>,
    scope_separator: &str,
    local_prefix: Option<&str>,
) -> Option<String> {
    let addr = match location {
        Location::Offset(off) => address_map
            .offset_to_addr(off)
            .unwrap_or_else(|| address_map.physical_addr(off)),
        Location::External { addr, .. } => addr,
        Location::PreLabel(rid) => {
            return resolve_pre_label_name(address_map, labels, rid).map(str::to_string);
        }
    };

    // 1. Check formatter-generated local label names (for example, `l00`).
    let base_name = if let Some(name) = local_label_names.and_then(|names| names.get(&location)) {
        name.clone()
    } else {
        // 2. Fall back to standard label resolution and local prefixing.
        let v = labels.get(&location)?;
        let l = resolve_label(v, addr.0, settings)?;
        apply_local_prefix(&l.name, l.label_type, local_prefix)
    };

    // 3. Prepend enclosing scope name when referenced from outside that scope.
    if let Location::Offset(off) = location
        && let Some(scope_name) = label_scope_names.and_then(|scopes| scopes.get(off))
    {
        let same_scope = current_scope_name.is_some_and(|curr| curr == scope_name);
        if !same_scope && base_name != scope_name {
            return Some(format!("{scope_name}{scope_separator}{base_name}"));
        }
    }

    Some(base_name)
}

/// Checks Tier 1 (`operand_offset`) on `site_loc` against `effective_addr`.
#[must_use]
fn tier1_symbolic_offset(
    site_loc: Location,
    effective_addr: Addr,
    annotations: &AnnotationManager,
    address_map: &AddressMap,
) -> Option<SymbolicOffset> {
    annotations
        .get(site_loc)
        .and_then(|e| e.operand_offset)
        .filter(|sym| sym.matches_target(effective_addr, address_map))
}

/// Checks Tier 1 (`operand_offset`) on `site_loc` with optional zero-page base bounds.
#[must_use]
pub(crate) fn resolve_tier1_symbolic_offset_for_mode(
    site_loc: Location,
    effective_addr: Addr,
    addressing: OffsetAddressing,
    annotations: &AnnotationManager,
    address_map: &AddressMap,
) -> Option<SymbolicOffset> {
    tier1_symbolic_offset(site_loc, effective_addr, annotations, address_map).filter(|sym| {
        !addressing.is_zero_page() || sym.base_addr(address_map).is_some_and(|b| b.0 <= 0x00FF)
    })
}

/// Checks Tier 2 (`address_offset`) on `effective_loc` and enforces zero-page base bounds.
#[must_use]
fn tier2_symbolic_offset(
    effective_loc: Location,
    annotations: &AnnotationManager,
    address_map: &AddressMap,
) -> Option<SymbolicOffset> {
    let effective_addr = address_map.location_to_addr(effective_loc)?;
    annotations
        .get(effective_loc)
        .and_then(|e| e.address_offset)
        .filter(|sym| {
            sym.matches_target(effective_addr, address_map)
                && (effective_addr.0 > 0x00FF
                    || sym.base_addr(address_map).is_some_and(|b| b.0 <= 0x00FF))
        })
}

/// Returns the unshadowed Tier 2 `address_offset` at `loc`, if active.
#[must_use]
pub(crate) fn active_tier2_symbolic_offset(
    loc: Location,
    labels: &BTreeMap<Location, Vec<Label>>,
    annotations: &AnnotationManager,
    address_map: &AddressMap,
) -> Option<SymbolicOffset> {
    let has_explicit_user_label = labels
        .get(&loc)
        .is_some_and(|v| v.iter().any(|l| l.kind == LabelKind::User));
    if has_explicit_user_label {
        return None;
    }
    tier2_symbolic_offset(loc, annotations, address_map)
}

/// Returns `true` when `loc` carries a valid Tier 2 `address_offset` and is not shadowed by an
/// explicit [`LabelKind::User`] label at `loc`.
///
/// This predicate drives preamble equate suppression (`state/blocks.rs`), body/mid-instruction
/// label suppression (`pipeline.rs`, `disassembler/line.rs`), and chained `sym.base` hex fallback.
#[must_use]
pub(crate) fn has_active_address_offset(
    loc: Location,
    labels: &BTreeMap<Location, Vec<Label>>,
    annotations: &AnnotationManager,
    address_map: &AddressMap,
) -> bool {
    active_tier2_symbolic_offset(loc, labels, annotations, address_map).is_some()
}

/// Resolves the active [`SymbolicOffset`] for an operand at `site_loc` targeting `effective_loc`
/// (`effective_addr`).
///
/// Checks Tier 1 (`operand_offset` on `site_loc`) before falling back to Tier 2
/// (`address_offset` on `effective_loc`). Only returns an offset when its non-zero
/// signed displacement satisfies [`SymbolicOffset::matches_target`].
///
/// # Examples
///
/// ```
/// use regenerator2000_core::disassembler::resolve_symbolic_offset;
/// use regenerator2000_core::state::{
///     Addr, AddressMap, AnnotationManager, ExternalSpace, Location, OffsetRadix, SymbolicOffset,
///     SymbolicOffsetBase,
/// };
///
/// let map = AddressMap::new(Addr(0x1000));
/// let mut annotations = AnnotationManager::default();
/// let zp_fb = Location::External { addr: Addr(0x00FB), space: ExternalSpace::Base };
/// let zp_fc = Location::External { addr: Addr(0x00FC), space: ExternalSpace::Base };
/// let zp_fa = Location::External { addr: Addr(0x00FA), space: ExternalSpace::Base };
/// let zp_hi = SymbolicOffset {
///     base: SymbolicOffsetBase::Location(zp_fb),
///     offset: 1,
///     radix: OffsetRadix::Decimal,
/// };
/// annotations.update(zp_fc, |e| e.address_offset = Some(zp_hi));
///
/// // Tier 2 resolves globally for any instruction referencing $00FC:
/// assert_eq!(
///     resolve_symbolic_offset(Location::Offset(0x0020), zp_fc, Addr(0x00FC), &annotations, &map),
///     Some(zp_hi)
/// );
///
/// // Tier 1 on a specific site overrides Tier 2 on that site only:
/// let site_override = SymbolicOffset {
///     base: SymbolicOffsetBase::Location(zp_fa),
///     offset: 2,
///     radix: OffsetRadix::Hex,
/// };
/// annotations.update(Location::Offset(0x0020), |e| e.operand_offset = Some(site_override));
/// assert_eq!(
///     resolve_symbolic_offset(Location::Offset(0x0020), zp_fc, Addr(0x00FC), &annotations, &map),
///     Some(site_override)
/// );
/// assert_eq!(
///     resolve_symbolic_offset(Location::Offset(0x0040), zp_fc, Addr(0x00FC), &annotations, &map),
///     Some(zp_hi)
/// );
/// ```
#[must_use]
pub fn resolve_symbolic_offset(
    site_loc: Location,
    effective_loc: Location,
    effective_addr: Addr,
    annotations: &AnnotationManager,
    address_map: &AddressMap,
) -> Option<SymbolicOffset> {
    tier1_symbolic_offset(site_loc, effective_addr, annotations, address_map)
        .or_else(|| tier2_symbolic_offset(effective_loc, annotations, address_map))
}

/// Resolves the active [`SymbolicOffset`] for an instruction addressing mode.
///
/// Checks `Tier 1 > User > Tier 2` and skips any offset with `base > $00FF` in zero-page modes.
#[must_use]
pub(crate) fn resolve_effective_symbolic_offset_for_mode(
    site_loc: Location,
    effective_loc: Location,
    effective_addr: Addr,
    addressing: OffsetAddressing,
    labels: &BTreeMap<Location, Vec<Label>>,
    annotations: &AnnotationManager,
    address_map: &AddressMap,
) -> Option<SymbolicOffset> {
    tier1_symbolic_offset(site_loc, effective_addr, annotations, address_map)
        .filter(|sym| {
            !addressing.is_zero_page() || sym.base_addr(address_map).is_some_and(|b| b.0 <= 0x00FF)
        })
        .or_else(|| {
            active_tier2_symbolic_offset(effective_loc, labels, annotations, address_map).filter(
                |sym| {
                    !addressing.is_zero_page()
                        || sym.base_addr(address_map).is_some_and(|b| b.0 <= 0x00FF)
                },
            )
        })
}

/// Resolves the active [`SymbolicOffset`] while honoring explicit [`LabelKind::User`] > Tier 2
/// precedence (`Tier 1 > User > Tier 2`).
#[must_use]
pub(crate) fn resolve_effective_symbolic_offset(
    site_loc: Location,
    effective_loc: Location,
    effective_addr: Addr,
    labels: &BTreeMap<Location, Vec<Label>>,
    annotations: &AnnotationManager,
    address_map: &AddressMap,
) -> Option<SymbolicOffset> {
    resolve_effective_symbolic_offset_for_mode(
        site_loc,
        effective_loc,
        effective_addr,
        OffsetAddressing::Absolute,
        labels,
        annotations,
        address_map,
    )
}

/// Resolves the active [`SymbolicOffset`] for a split byte-table pair `(first_loc, second_loc)`
/// targeting `effective_loc` (`effective_addr`).
///
/// Checks Tier 1 on both halves before falling back to unshadowed Tier 2.
#[must_use]
pub(crate) fn resolve_split_pair_effective_symbolic_offset(
    first_loc: Location,
    second_loc: Location,
    effective_loc: Location,
    effective_addr: Addr,
    labels: &BTreeMap<Location, Vec<Label>>,
    annotations: &AnnotationManager,
    address_map: &AddressMap,
) -> Option<SymbolicOffset> {
    tier1_symbolic_offset(first_loc, effective_addr, annotations, address_map)
        .or_else(|| tier1_symbolic_offset(second_loc, effective_addr, annotations, address_map))
        .or_else(|| active_tier2_symbolic_offset(effective_loc, labels, annotations, address_map))
}

/// Target location, active [`SymbolicOffset`], and ambiguity state produced without formatting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SymbolicOutcome {
    /// Concrete target [`Location`] when `resolution` resolved unambiguously.
    pub effective_loc: Option<Location>,
    /// Active [`SymbolicOffset`] applied to this operand, if any.
    pub sym: Option<SymbolicOffset>,
    /// `true` when `resolution` was `ResolutionTarget::Ambiguous` without a Tier 1 override
    /// or scoped zero-page variable alias.
    pub is_ambiguous_without_override: bool,
    /// `true` when a scoped zero-page variable alias takes precedence over Tier 2 / label lookup.
    pub has_scope_var: bool,
}

/// Result of resolving an operand target across `Location`, `PreLabel`, and `Ambiguous`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ResolvedTargetOutput {
    /// Formatted label, symbolic-offset expression, or region `PreLabel` name.
    pub label: Option<String>,
    /// Active [`SymbolicOffset`] applied to this operand, if any.
    pub sym: Option<SymbolicOffset>,
    /// Concrete target [`Location`] when `resolution` resolved unambiguously.
    pub effective_loc: Option<Location>,
    /// `true` when `resolution` was `ResolutionTarget::Ambiguous` without a Tier 1 override.
    pub is_ambiguous_without_override: bool,
}

/// Resolves the target location, active [`SymbolicOffset`], and ambiguity state for `resolution`
/// across `Location` (including `Location::PreLabel`) and `Ambiguous` without formatting strings.
#[must_use]
#[allow(clippy::too_many_arguments)]
pub(crate) fn resolve_target_symbolic_outcome(
    site_loc: Location,
    secondary_site_loc: Option<Location>,
    resolution: &ResolutionTarget,
    target_addr: Addr,
    addressing: OffsetAddressing,
    labels: &BTreeMap<Location, Vec<Label>>,
    annotations: &AnnotationManager,
    address_map: &AddressMap,
    current_scope_vars: Option<&BTreeMap<Addr, String>>,
) -> SymbolicOutcome {
    let tier1 = resolve_tier1_symbolic_offset_for_mode(
        site_loc,
        target_addr,
        addressing,
        annotations,
        address_map,
    )
    .or_else(|| {
        secondary_site_loc.and_then(|sec| {
            resolve_tier1_symbolic_offset_for_mode(
                sec,
                target_addr,
                addressing,
                annotations,
                address_map,
            )
        })
    });

    let effective_loc = match *resolution {
        ResolutionTarget::Location(eff_loc) if !matches!(eff_loc, Location::PreLabel(_)) => {
            Some(eff_loc)
        }
        ResolutionTarget::Location(_) | ResolutionTarget::Ambiguous(_) => None,
    };

    if tier1.is_none()
        && target_addr.0 <= 0x00FF
        && current_scope_vars.is_some_and(|vars| vars.contains_key(&target_addr))
    {
        return SymbolicOutcome {
            effective_loc,
            sym: None,
            is_ambiguous_without_override: false,
            has_scope_var: true,
        };
    }

    match *resolution {
        ResolutionTarget::Location(eff_loc) => {
            let sym = tier1.or_else(|| {
                active_tier2_symbolic_offset(eff_loc, labels, annotations, address_map).filter(
                    |s| {
                        !addressing.is_zero_page()
                            || s.base_addr(address_map).is_some_and(|b| b.0 <= 0x00FF)
                    },
                )
            });
            SymbolicOutcome {
                effective_loc,
                sym,
                is_ambiguous_without_override: false,
                has_scope_var: false,
            }
        }
        ResolutionTarget::Ambiguous(_) => SymbolicOutcome {
            effective_loc: None,
            sym: tier1,
            is_ambiguous_without_override: tier1.is_none(),
            has_scope_var: false,
        },
    }
}

/// Resolves both symbolic formatting and target metadata for `resolution` in one shared pass.
#[must_use]
#[allow(clippy::too_many_arguments)]
pub(crate) fn resolve_target_symbol(
    site_loc: Location,
    secondary_site_loc: Option<Location>,
    resolution: &ResolutionTarget,
    target_addr: Addr,
    addressing: OffsetAddressing,
    address_map: &AddressMap,
    labels: &BTreeMap<Location, Vec<Label>>,
    settings: &DocumentSettings,
    annotations: &AnnotationManager,
    local_label_names: Option<&BTreeMap<Location, String>>,
    label_scope_names: Option<&ScopeNameMap>,
    current_scope_name: Option<&str>,
    current_scope_vars: Option<&BTreeMap<Addr, String>>,
    scope_separator: &str,
    local_prefix: Option<&str>,
    parens: OffsetParentheses,
    format_base_hex: impl FnOnce(Addr) -> String,
) -> ResolvedTargetOutput {
    let SymbolicOutcome {
        effective_loc,
        sym,
        is_ambiguous_without_override,
        has_scope_var,
    } = resolve_target_symbolic_outcome(
        site_loc,
        secondary_site_loc,
        resolution,
        target_addr,
        addressing,
        labels,
        annotations,
        address_map,
        current_scope_vars,
    );

    if has_scope_var && let Some(alias) = current_scope_vars.and_then(|vars| vars.get(&target_addr))
    {
        return ResolvedTargetOutput {
            label: Some(alias.clone()),
            sym: None,
            effective_loc,
            is_ambiguous_without_override: false,
        };
    }

    let label = if let Some(s) = sym {
        Some(format_symbolic_offset_expr(
            s,
            address_map,
            labels,
            settings,
            annotations,
            local_label_names,
            label_scope_names,
            current_scope_name,
            current_scope_vars,
            scope_separator,
            local_prefix,
            parens,
            format_base_hex,
        ))
    } else {
        match *resolution {
            ResolutionTarget::Location(eff_loc) => format_active_offset_or_label(
                None,
                eff_loc,
                address_map,
                labels,
                settings,
                annotations,
                local_label_names,
                label_scope_names,
                current_scope_name,
                current_scope_vars,
                scope_separator,
                local_prefix,
                parens,
                format_base_hex,
            ),
            ResolutionTarget::Ambiguous(_) => None,
        }
    };

    ResolvedTargetOutput {
        label,
        sym,
        effective_loc,
        is_ambiguous_without_override,
    }
}

/// Formats `sym` into an assembler expression while guarding against chained Tier 2 suppression.
///
/// If `sym.base` carries an unshadowed Tier 2 `address_offset`, its `System` or `Auto` label
/// definition is suppressed from the output, so `format_base_hex(base_addr)` renders a valid hex literal.
#[must_use]
#[allow(clippy::too_many_arguments)]
pub(crate) fn format_symbolic_offset_expr(
    sym: SymbolicOffset,
    address_map: &AddressMap,
    labels: &BTreeMap<Location, Vec<Label>>,
    settings: &DocumentSettings,
    annotations: &AnnotationManager,
    local_label_names: Option<&BTreeMap<Location, String>>,
    label_scope_names: Option<&ScopeNameMap>,
    current_scope_name: Option<&str>,
    current_scope_vars: Option<&BTreeMap<Addr, String>>,
    scope_separator: &str,
    local_prefix: Option<&str>,
    parens: OffsetParentheses,
    format_base_hex: impl FnOnce(Addr) -> String,
) -> String {
    let base_loc = sym.base.to_location();
    let scoped_base = sym
        .base_addr(address_map)
        .filter(|addr| addr.0 <= 0x00FF)
        .and_then(|addr| current_scope_vars.and_then(|vars| vars.get(&addr)))
        .cloned();
    let base_name = scoped_base
        .or_else(|| {
            (!has_active_address_offset(base_loc, labels, annotations, address_map))
                .then(|| {
                    resolve_label_name(
                        base_loc,
                        labels,
                        address_map,
                        settings,
                        local_label_names,
                        label_scope_names,
                        current_scope_name,
                        scope_separator,
                        local_prefix,
                    )
                })
                .flatten()
        })
        .unwrap_or_else(|| {
            let base_addr = sym.base_addr(address_map).unwrap_or(Addr::ZERO);
            format_base_hex(base_addr)
        });
    sym.format_expression(&base_name, parens)
}

/// Shared 5-tier symbol and symbolic-offset expression resolver given a pre-resolved active [`SymbolicOffset`].
#[must_use]
#[allow(clippy::too_many_arguments)]
fn format_active_offset_or_label(
    active_offset: Option<SymbolicOffset>,
    effective_loc: Location,
    address_map: &AddressMap,
    labels: &BTreeMap<Location, Vec<Label>>,
    settings: &DocumentSettings,
    annotations: &AnnotationManager,
    local_label_names: Option<&BTreeMap<Location, String>>,
    label_scope_names: Option<&ScopeNameMap>,
    current_scope_name: Option<&str>,
    current_scope_vars: Option<&BTreeMap<Addr, String>>,
    scope_separator: &str,
    local_prefix: Option<&str>,
    parens: OffsetParentheses,
    format_base_hex: impl FnOnce(Addr) -> String,
) -> Option<String> {
    if let Some(sym) = active_offset {
        return Some(format_symbolic_offset_expr(
            sym,
            address_map,
            labels,
            settings,
            annotations,
            local_label_names,
            label_scope_names,
            current_scope_name,
            current_scope_vars,
            scope_separator,
            local_prefix,
            parens,
            format_base_hex,
        ));
    }

    resolve_label_name(
        effective_loc,
        labels,
        address_map,
        settings,
        local_label_names,
        label_scope_names,
        current_scope_name,
        scope_separator,
        local_prefix,
    )
}

/// Resolves a formatted symbol or [`SymbolicOffset`] expression for `effective_loc` (`effective_addr`)
/// at `site_loc`.
///
/// Enforces the 5-tier precedence order:
///
/// 1. Tier 1 (`operand_offset` on `site_loc`)
/// 2. Explicit [`LabelKind::User`] label at `effective_loc`
/// 3. Tier 2 (`address_offset` on `effective_loc`)
/// 4. [`LabelKind::System`] label at `effective_loc`
/// 5. [`LabelKind::Auto`] label at `effective_loc`
///
/// When `parens` is [`OffsetParentheses::Parenthesized`] (inside `#<`, `#>`, `<`, and `>` byte
/// extractors), non-zero offset expressions wrap in parentheses (`"(sub_C100 - 1)"`). When
/// `sym.base` is unlabelled, excluded, or suppressed by Tier 2, `format_base_hex` renders the
/// fallback hex base.
///
/// # Examples
///
/// ```
/// use regenerator2000_core::disassembler::resolve_symbolic_label_name;
/// use regenerator2000_core::state::{
///     Addr, AddressMap, AnnotationManager, DocumentSettings, ExternalSpace, Label, LabelKind,
///     LabelType, Location, OffsetParentheses, OffsetRadix, SymbolicOffset, SymbolicOffsetBase,
/// };
/// use std::collections::BTreeMap;
///
/// let map = AddressMap::new(Addr(0x2000));
/// let loc_c100 = Location::External { addr: Addr(0xC100), space: ExternalSpace::Base };
/// let loc_c0ff = Location::External { addr: Addr(0xC0FF), space: ExternalSpace::Base };
/// let site_loc = Location::Offset(0);
/// let mut labels = BTreeMap::new();
/// labels.insert(
///     loc_c100,
///     vec![Label {
///         name: "sub_C100".to_string(),
///         kind: LabelKind::User,
///         label_type: LabelType::Subroutine,
///     }],
/// );
/// let mut annotations = AnnotationManager::default();
/// annotations.update(site_loc, |e| {
///     e.operand_offset = Some(SymbolicOffset {
///         base: SymbolicOffsetBase::Location(loc_c100),
///         offset: -1,
///         radix: OffsetRadix::Decimal,
///     });
/// });
///
/// let settings = DocumentSettings::default();
/// let unparenthesized = resolve_symbolic_label_name(
///     site_loc,
///     loc_c0ff,
///     Addr(0xC0FF),
///     &map,
///     &labels,
///     &settings,
///     &annotations,
///     None,
///     None,
///     None,
///     ".",
///     Some("_"),
///     OffsetParentheses::Bare,
///     |base| format!("${base:04x}"),
/// );
/// assert_eq!(unparenthesized.as_deref(), Some("sub_C100 - 1"));
///
/// let parenthesized = resolve_symbolic_label_name(
///     site_loc,
///     loc_c0ff,
///     Addr(0xC0FF),
///     &map,
///     &labels,
///     &settings,
///     &annotations,
///     None,
///     None,
///     None,
///     ".",
///     Some("_"),
///     OffsetParentheses::Parenthesized,
///     |base| format!("${base:04x}"),
/// );
/// assert_eq!(parenthesized.as_deref(), Some("(sub_C100 - 1)"));
/// ```
#[must_use]
#[allow(clippy::too_many_arguments)]
pub fn resolve_symbolic_label_name(
    site_loc: Location,
    effective_loc: Location,
    effective_addr: Addr,
    address_map: &AddressMap,
    labels: &BTreeMap<Location, Vec<Label>>,
    settings: &DocumentSettings,
    annotations: &AnnotationManager,
    local_label_names: Option<&BTreeMap<Location, String>>,
    label_scope_names: Option<&ScopeNameMap>,
    current_scope_name: Option<&str>,
    scope_separator: &str,
    local_prefix: Option<&str>,
    parens: OffsetParentheses,
    format_base_hex: impl FnOnce(Addr) -> String,
) -> Option<String> {
    resolve_symbolic_label_name_for_mode(
        site_loc,
        effective_loc,
        effective_addr,
        OffsetAddressing::Absolute,
        address_map,
        labels,
        settings,
        annotations,
        local_label_names,
        label_scope_names,
        current_scope_name,
        scope_separator,
        local_prefix,
        parens,
        format_base_hex,
    )
}

/// Resolves a symbol or [`SymbolicOffset`] expression and enforces zero-page base bounds in
/// zero-page addressing modes.
#[must_use]
#[allow(clippy::too_many_arguments)]
pub(crate) fn resolve_symbolic_label_name_for_mode(
    site_loc: Location,
    effective_loc: Location,
    effective_addr: Addr,
    addressing: OffsetAddressing,
    address_map: &AddressMap,
    labels: &BTreeMap<Location, Vec<Label>>,
    settings: &DocumentSettings,
    annotations: &AnnotationManager,
    local_label_names: Option<&BTreeMap<Location, String>>,
    label_scope_names: Option<&ScopeNameMap>,
    current_scope_name: Option<&str>,
    scope_separator: &str,
    local_prefix: Option<&str>,
    parens: OffsetParentheses,
    format_base_hex: impl FnOnce(Addr) -> String,
) -> Option<String> {
    let active_offset = resolve_effective_symbolic_offset_for_mode(
        site_loc,
        effective_loc,
        effective_addr,
        addressing,
        labels,
        annotations,
        address_map,
    );
    format_active_offset_or_label(
        active_offset,
        effective_loc,
        address_map,
        labels,
        settings,
        annotations,
        local_label_names,
        label_scope_names,
        current_scope_name,
        None,
        scope_separator,
        local_prefix,
        parens,
        format_base_hex,
    )
}

/// Computes local label names within `[start_pc, end_pc]` from raw state slices.
#[must_use]
#[allow(clippy::too_many_arguments)]
pub(crate) fn compute_local_label_names_in_range(
    opcodes: &[Option<Opcode>; 256],
    data: &[u8],
    address_map: &AddressMap,
    labels: &BTreeMap<Location, Vec<Label>>,
    annotations: &AnnotationManager,
    start_pc: usize,
    end_pc: usize,
    formatter: &dyn Formatter,
) -> BTreeMap<Location, String> {
    let mut local_names = BTreeMap::new();
    if start_pc >= data.len() || address_map.offset_to_addr(start_pc).is_none() {
        return local_names;
    }

    let span_end = address_map.span_end_at(start_pc, data.len());
    let clamped_end_pc = end_pc.min(span_end.saturating_sub(1));
    if start_pc > clamped_end_pc {
        return local_names;
    }

    let mut local_count = 0;

    let mut current_pc = start_pc;
    while current_pc <= clamped_end_pc && current_pc < span_end {
        let bytes_consumed = data
            .get(current_pc)
            .and_then(|&b| opcodes.get(b as usize).and_then(|op| op.as_ref()))
            .map_or(1, |op| op.size as usize)
            .min(span_end - current_pc);

        for offset in 0..bytes_consumed {
            let check_pc = current_pc + offset;
            if check_pc > clamped_end_pc {
                break;
            }
            if check_pc == start_pc {
                continue;
            }

            let current_loc = Location::Offset(check_pc);
            // Skip addresses suppressed by Tier 2 `address_offset` so sequential local label
            // numbering (`l00`, `l01`, ...) stays contiguous even when `auto_analyze == false`.
            if !has_active_address_offset(current_loc, labels, annotations, address_map)
                && let Some(labels_at_loc) = labels.get(&current_loc)
            {
                let has_user_or_system = labels_at_loc
                    .iter()
                    .any(|l| l.kind == LabelKind::User || l.kind == LabelKind::System);

                if !has_user_or_system && let Some(name) = formatter.format_local_label(local_count)
                {
                    local_names.insert(current_loc, name);
                }
                local_count += 1;
            }
        }
        current_pc += bytes_consumed;
    }

    local_names
}

/// Computes local label names within the byte-offset range `[start_pc, end_pc]`.
#[must_use]
pub fn compute_local_label_names(
    opcodes: &[Option<Opcode>; 256],
    ctx: &DisassemblyContext<'_>,
    start_pc: usize,
    end_pc: usize,
    formatter: &dyn Formatter,
) -> BTreeMap<Location, String> {
    compute_local_label_names_in_range(
        opcodes,
        ctx.data,
        ctx.address_map,
        ctx.labels,
        ctx.annotations,
        start_pc,
        end_pc,
        formatter,
    )
}

/// Maps annotated lexical scopes to their enclosing scope names in `O(S)` time.
#[must_use]
pub fn compute_scope_names(
    ctx: &DisassemblyContext<'_>,
    _formatter: &dyn Formatter,
) -> ScopeNameMap {
    let mut scope_names = ScopeNameMap::default();
    if ctx.data.is_empty() {
        return scope_names;
    }
    for (&start_off, &end_off) in ctx.annotations.scopes() {
        let start_loc = Location::Offset(start_off);
        // Only register a named scope header when `start` has a visible label not suppressed by Tier 2.
        if start_off < ctx.data.len()
            && !has_active_address_offset(start_loc, ctx.labels, ctx.annotations, ctx.address_map)
            && let Some(v) = ctx.labels.get(&start_loc)
            && let Some(start_addr) = ctx.address_map.offset_to_addr(start_off)
            && let Some(label) = resolve_label(v, start_addr.0, ctx.settings)
        {
            let span_end = ctx.address_map.span_end_at(start_off, ctx.data.len());
            let clamped_end_off = end_off.min(span_end.saturating_sub(1));
            if start_off <= clamped_end_off {
                scope_names.insert_range(start_off, clamped_end_off, label.name.clone());
            }
        }
    }
    scope_names
}

/// Gets the formatted label name at `location`, if any.
#[must_use]
pub fn label_name(
    location: Location,
    labels: &BTreeMap<Location, Vec<Label>>,
    address_map: &AddressMap,
    formatter: &dyn Formatter,
    settings: &DocumentSettings,
) -> Option<String> {
    let addr = match location {
        Location::Offset(off) => address_map
            .offset_to_addr(off)
            .unwrap_or_else(|| address_map.physical_addr(off)),
        Location::External { addr, .. } => addr,
        Location::PreLabel(rid) => address_map.location_to_addr(Location::PreLabel(rid))?,
    };
    let v = labels.get(&location)?;
    let l = resolve_label(v, addr.0, settings)?;
    let prefixed = apply_local_prefix(&l.name, l.label_type, formatter.local_label_prefix());
    Some(formatter.format_label(&prefixed))
}

/// Resolves the line label at `location`, suppressing addresses with an active Tier 2 `address_offset`
/// and checking `local_label_names` before [`label_name`].
#[must_use]
pub(crate) fn resolve_line_label(
    location: Location,
    local_label_names: Option<&BTreeMap<Location, String>>,
    labels: &BTreeMap<Location, Vec<Label>>,
    address_map: &AddressMap,
    annotations: &AnnotationManager,
    formatter: &dyn Formatter,
    settings: &DocumentSettings,
) -> Option<String> {
    if has_active_address_offset(location, labels, annotations, address_map) {
        return None;
    }
    if let Some(local_name) = local_label_names.and_then(|names| names.get(&location)) {
        return Some(local_name.clone());
    }
    label_name(location, labels, address_map, formatter, settings)
}

/// Gets the control-flow target address for a decoded `JMP`, `JSR`, or branch opcode.
#[must_use]
pub fn arrow_target_address_for_opcode(
    opcode: &Opcode,
    bytes: &[u8],
    address: Addr,
) -> Option<Addr> {
    use crate::cpu::AddressingMode;

    if !opcode.is_flow_control_with_target() {
        return None;
    }

    match opcode.mode {
        AddressingMode::Absolute => {
            let b1 = *bytes.get(1)?;
            let b2 = *bytes.get(2)?;
            Some(Addr(u16::from(b2) << 8 | u16::from(b1)))
        }
        AddressingMode::Relative => {
            let b1 = *bytes.get(1)?;
            let offset = b1 as i8;
            Some(address.wrapping_add(2).wrapping_add(offset as u16))
        }
        _ => None,
    }
}

/// Gets the memory or branch address that a decoded opcode references.
#[must_use]
pub fn referenced_address_for_opcode(opcode: &Opcode, bytes: &[u8], address: Addr) -> Option<Addr> {
    use crate::cpu::AddressingMode;

    match opcode.mode {
        AddressingMode::Absolute
        | AddressingMode::AbsoluteX
        | AddressingMode::AbsoluteY
        | AddressingMode::Indirect => {
            let b1 = *bytes.get(1)?;
            let b2 = *bytes.get(2)?;
            Some(Addr(u16::from(b2) << 8 | u16::from(b1)))
        }
        AddressingMode::ZeroPage
        | AddressingMode::ZeroPageX
        | AddressingMode::ZeroPageY
        | AddressingMode::IndirectX
        | AddressingMode::IndirectY => {
            let b1 = *bytes.get(1)?;
            Some(Addr(u16::from(b1)))
        }
        AddressingMode::Relative => {
            let b1 = *bytes.get(1)?;
            let offset = b1 as i8;
            Some(address.wrapping_add(2).wrapping_add(offset as u16))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{ExternalSpace, OffsetRadix, SymbolicOffsetBase};

    fn loc_compat(addr: Addr, map: &AddressMap, len: usize) -> Location {
        map.addr_to_location_fallback(addr, len)
    }

    fn sym_loc(base: Location, offset: i16, radix: OffsetRadix) -> SymbolicOffset {
        SymbolicOffset {
            base: SymbolicOffsetBase::Location(base),
            offset,
            radix,
        }
    }

    #[test]
    fn test_resolve_label_precedence() {
        let settings = DocumentSettings::default();
        let labels = vec![
            Label {
                name: "auto_label".to_string(),
                kind: LabelKind::Auto,
                label_type: LabelType::Subroutine,
            },
            Label {
                name: "user_label".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::Subroutine,
            },
            Label {
                name: "sys_label".to_string(),
                kind: LabelKind::System,
                label_type: LabelType::Subroutine,
            },
        ];

        let resolved = resolve_label(&labels, 0x1000, &settings);
        assert_eq!(resolved.map(|l| l.name.as_str()), Some("user_label"));
    }

    #[test]
    fn test_resolve_symbolic_label_five_tier_precedence() {
        let settings = DocumentSettings::default();
        let map = AddressMap::new(Addr(0x1000));
        let len = 0x1100;
        let site_loc = loc_compat(Addr(0x1020), &map, len);
        let site_1050 = loc_compat(Addr(0x1050), &map, len);
        let loc_2000 = loc_compat(Addr(0x2000), &map, len);
        let loc_1fff = loc_compat(Addr(0x1FFF), &map, len);
        let loc_1ffe = loc_compat(Addr(0x1FFE), &map, len);
        let loc_3000 = loc_compat(Addr(0x3000), &map, len);
        let loc_fb = loc_compat(Addr(0x00FB), &map, len);
        let loc_fc = loc_compat(Addr(0x00FC), &map, len);
        let loc_fe = loc_compat(Addr(0x00FE), &map, len);

        let mut labels: BTreeMap<Location, Vec<Label>> = BTreeMap::new();
        let mut annotations = AnnotationManager::default();

        // Base labels
        labels.insert(
            loc_2000,
            vec![Label {
                name: "table_2000".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::UserDefined,
            }],
        );
        labels.insert(
            loc_fb,
            vec![Label {
                name: "zp_ptr".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::UserDefined,
            }],
        );

        // 1. Tier 1 (operand_offset) > Explicit User label AND Tier 2 (address_offset)
        labels.insert(
            loc_1fff,
            vec![Label {
                name: "rts_label".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::UserDefined,
            }],
        );
        annotations.update(loc_1fff, |e| {
            e.address_offset = Some(sym_loc(loc_1ffe, 1, OffsetRadix::Decimal));
        });
        annotations.update(site_loc, |e| {
            e.operand_offset = Some(sym_loc(loc_2000, -1, OffsetRadix::Decimal));
        });

        let resolved_t1 = resolve_symbolic_label_name(
            site_loc,
            loc_1fff,
            Addr(0x1FFF),
            &map,
            &labels,
            &settings,
            &annotations,
            None,
            None,
            None,
            ".",
            None,
            OffsetParentheses::Bare,
            |a| format!("${a:04x}"),
        );
        assert_eq!(resolved_t1.as_deref(), Some("table_2000 - 1"));

        // 2. Explicit User label > Tier 2 (address_offset) when Tier 1 is None (defense-in-depth)
        labels.insert(
            loc_fc,
            vec![Label {
                name: "explicit_fc".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::UserDefined,
            }],
        );
        annotations.update(loc_fc, |e| {
            e.address_offset = Some(sym_loc(loc_fb, 1, OffsetRadix::Decimal));
        });
        let resolved_user_over_t2 = resolve_symbolic_label_name(
            site_1050,
            loc_fc,
            Addr(0x00FC),
            &map,
            &labels,
            &settings,
            &annotations,
            None,
            None,
            None,
            ".",
            None,
            OffsetParentheses::Bare,
            |a| format!("${a:02x}"),
        );
        assert_eq!(resolved_user_over_t2.as_deref(), Some("explicit_fc"));

        // 3. Tier 2 (address_offset) > System and Auto labels
        labels.insert(
            loc_fc,
            vec![
                Label {
                    name: "SYS_FC".to_string(),
                    kind: LabelKind::System,
                    label_type: LabelType::Predefined,
                },
                Label {
                    name: "zpa_FC".to_string(),
                    kind: LabelKind::Auto,
                    label_type: LabelType::ZeroPageAbsoluteAddress,
                },
            ],
        );
        let resolved_t2 = resolve_symbolic_label_name(
            site_1050,
            loc_fc,
            Addr(0x00FC),
            &map,
            &labels,
            &settings,
            &annotations,
            None,
            None,
            None,
            ".",
            None,
            OffsetParentheses::Bare,
            |a| format!("${a:02x}"),
        );
        assert_eq!(resolved_t2.as_deref(), Some("zp_ptr + 1"));

        // 4. System > Auto > None when no symbolic offsets exist
        annotations.update(loc_fc, |e| e.address_offset = None);
        let resolved_sys = resolve_symbolic_label_name(
            site_1050,
            loc_fc,
            Addr(0x00FC),
            &map,
            &labels,
            &settings,
            &annotations,
            None,
            None,
            None,
            ".",
            None,
            OffsetParentheses::Bare,
            |a| format!("${a:02x}"),
        );
        assert_eq!(resolved_sys.as_deref(), Some("SYS_FC"));

        labels
            .get_mut(&loc_fc)
            .expect("label at $00FC should exist")
            .retain(|l| l.kind == LabelKind::Auto);
        let resolved_auto = resolve_symbolic_label_name(
            site_1050,
            loc_fc,
            Addr(0x00FC),
            &map,
            &labels,
            &settings,
            &annotations,
            None,
            None,
            None,
            ".",
            None,
            OffsetParentheses::Bare,
            |a| format!("${a:02x}"),
        );
        assert_eq!(resolved_auto.as_deref(), Some("zpa_FC"));

        let resolved_none = resolve_symbolic_label_name(
            site_1050,
            loc_fe,
            Addr(0x00FE),
            &map,
            &labels,
            &settings,
            &annotations,
            None,
            None,
            None,
            ".",
            None,
            OffsetParentheses::Bare,
            |a| format!("${a:02x}"),
        );
        assert_eq!(resolved_none, None);

        // 5. Mismatched target ignored ($3000 - 1 = $2FFF != $1FFF)
        annotations.update(site_loc, |e| {
            e.operand_offset = Some(sym_loc(loc_3000, -1, OffsetRadix::Decimal));
        });
        assert_eq!(
            resolve_symbolic_offset(site_loc, loc_1fff, Addr(0x1FFF), &annotations, &map),
            SymbolicOffset::from_base_and_effective(
                SymbolicOffsetBase::Location(loc_1ffe),
                Addr(0x1FFF),
                OffsetRadix::Decimal,
                &map,
            )
        );
        annotations.update(loc_1fff, |e| e.address_offset = None);
        assert_eq!(
            resolve_symbolic_offset(site_loc, loc_1fff, Addr(0x1FFF), &annotations, &map),
            None
        );
    }

    #[test]
    fn test_resolve_symbolic_label_rename_propagation_scopes_and_unlabelled_base() {
        let settings = DocumentSettings::default();
        let map = AddressMap::new(Addr(0x1000));
        let len = 0x2000;
        let loc_1000 = loc_compat(Addr(0x1000), &map, len);
        let loc_1010 = loc_compat(Addr(0x1010), &map, len);
        let loc_1011 = loc_compat(Addr(0x1011), &map, len);
        let loc_1012 = loc_compat(Addr(0x1012), &map, len);
        let loc_2000 = loc_compat(Addr(0x2000), &map, len);
        let loc_fb = loc_compat(Addr(0x00FB), &map, len);
        let loc_fc = loc_compat(Addr(0x00FC), &map, len);
        let loc_fd = loc_compat(Addr(0x00FD), &map, len);
        let loc_fe = loc_compat(Addr(0x00FE), &map, len);
        let loc_ed = loc_compat(Addr(0x00ED), &map, len);
        let loc_ee = loc_compat(Addr(0x00EE), &map, len);
        let loc_0400 = loc_compat(Addr(0x0400), &map, len);
        let loc_0428 = loc_compat(Addr(0x0428), &map, len);

        let mut labels: BTreeMap<Location, Vec<Label>> = BTreeMap::new();
        let mut annotations = AnnotationManager::default();

        // 1. Dynamic rename propagation without touching $00FC
        labels.insert(
            loc_fb,
            vec![Label {
                name: "zp_ptr".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::UserDefined,
            }],
        );
        annotations.update(loc_fc, |e| {
            e.address_offset = Some(sym_loc(loc_fb, 1, OffsetRadix::Decimal));
        });
        assert_eq!(
            resolve_symbolic_label_name(
                loc_1000,
                loc_fc,
                Addr(0x00FC),
                &map,
                &labels,
                &settings,
                &annotations,
                None,
                None,
                None,
                ".",
                None,
                OffsetParentheses::Bare,
                |a| format!("${a:02x}"),
            )
            .as_deref(),
            Some("zp_ptr + 1")
        );

        labels
            .get_mut(&loc_fb)
            .expect("label at $00FB should exist")[0]
            .name = "screen_ptr".to_string();
        assert_eq!(
            resolve_symbolic_label_name(
                loc_1000,
                loc_fc,
                Addr(0x00FC),
                &map,
                &labels,
                &settings,
                &annotations,
                None,
                None,
                None,
                ".",
                None,
                OffsetParentheses::Bare,
                |a| format!("${a:02x}"),
            )
            .as_deref(),
            Some("screen_ptr + 1")
        );

        // 2. Scoped base from outside vs inside scope ("irq.ptr + 1", "irq::ptr + 1", "ptr + 1")
        labels.insert(
            loc_1010,
            vec![Label {
                name: "ptr".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::UserDefined,
            }],
        );
        let mut scope_names = ScopeNameMap::default();
        assert!(scope_names.is_empty());
        // `origin` is `$1000`, so `$1000..=$1020` maps to byte offsets `0x00..=0x20`.
        scope_names.insert_range(0x00, 0x20, "irq".to_string());
        assert!(!scope_names.is_empty());
        assert_eq!(scope_names.get(0x1000), None);
        assert_eq!(scope_names.get(0x00), Some("irq"));
        assert_eq!(scope_names.get(0x10), Some("irq"));
        assert_eq!(scope_names.get(0x20), Some("irq"));
        assert_eq!(scope_names.get(0x21), None);
        annotations.update(loc_1011, |e| {
            e.address_offset = Some(sym_loc(loc_1010, 1, OffsetRadix::Decimal));
        });

        assert_eq!(
            resolve_symbolic_label_name(
                loc_2000,
                loc_1011,
                Addr(0x1011),
                &map,
                &labels,
                &settings,
                &annotations,
                None,
                Some(&scope_names),
                None,
                ".",
                None,
                OffsetParentheses::Bare,
                |a| format!("${a:04x}"),
            )
            .as_deref(),
            Some("irq.ptr + 1")
        );
        assert_eq!(
            resolve_symbolic_label_name(
                loc_2000,
                loc_1011,
                Addr(0x1011),
                &map,
                &labels,
                &settings,
                &annotations,
                None,
                Some(&scope_names),
                None,
                "::",
                None,
                OffsetParentheses::Bare,
                |a| format!("${a:04x}"),
            )
            .as_deref(),
            Some("irq::ptr + 1")
        );
        assert_eq!(
            resolve_symbolic_label_name(
                loc_1012,
                loc_1011,
                Addr(0x1011),
                &map,
                &labels,
                &settings,
                &annotations,
                None,
                Some(&scope_names),
                Some("irq"),
                ".",
                None,
                OffsetParentheses::Bare,
                |a| format!("${a:04x}"),
            )
            .as_deref(),
            Some("ptr + 1")
        );

        // 3. LocalUserDefined base with assembler local prefixes (_, ., @, None)
        labels.insert(
            loc_fd,
            vec![Label {
                name: "tmp".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::LocalUserDefined,
            }],
        );
        annotations.update(loc_fe, |e| {
            e.address_offset = Some(sym_loc(loc_fd, 1, OffsetRadix::Decimal));
        });
        for (prefix, expected) in [
            (Some("_"), "_tmp + 1"),
            (Some("."), ".tmp + 1"),
            (Some("@"), "@tmp + 1"),
            (None, "tmp + 1"),
        ] {
            assert_eq!(
                resolve_symbolic_label_name(
                    loc_1000,
                    loc_fe,
                    Addr(0x00FE),
                    &map,
                    &labels,
                    &settings,
                    &annotations,
                    None,
                    None,
                    None,
                    ".",
                    prefix,
                    OffsetParentheses::Bare,
                    |a| format!("${a:02x}"),
                )
                .as_deref(),
                Some(expected)
            );
        }

        // 4. Unlabelled / excluded base invokes format_base_hex
        annotations.update(loc_ee, |e| {
            e.address_offset = Some(sym_loc(loc_ed, 1, OffsetRadix::Decimal));
        });
        annotations.update(loc_0428, |e| {
            e.address_offset = Some(sym_loc(loc_0400, 40, OffsetRadix::Decimal));
        });
        assert_eq!(
            resolve_symbolic_label_name(
                loc_1000,
                loc_ee,
                Addr(0x00EE),
                &map,
                &labels,
                &settings,
                &annotations,
                None,
                None,
                None,
                ".",
                None,
                OffsetParentheses::Bare,
                |a| format!("${a:02x}"),
            )
            .as_deref(),
            Some("$ed + 1")
        );
        assert_eq!(
            resolve_symbolic_label_name(
                loc_1000,
                loc_0428,
                Addr(0x0428),
                &map,
                &labels,
                &settings,
                &annotations,
                None,
                None,
                None,
                ".",
                None,
                OffsetParentheses::Bare,
                |a| format!("${a:04x}"),
            )
            .as_deref(),
            Some("$0400 + 40")
        );
    }

    #[test]
    fn test_resolve_symbolic_label_suppressed_base_falls_back_to_hex_unless_user_label() {
        let settings = DocumentSettings::default();
        let map = AddressMap::new(Addr(0x1000));
        let len = 0x100;
        let loc_1000 = loc_compat(Addr(0x1000), &map, len);
        let loc_1001 = loc_compat(Addr(0x1001), &map, len);
        let loc_1010 = loc_compat(Addr(0x1010), &map, len);
        let loc_d020 = Location::External {
            addr: Addr(0xD020),
            space: ExternalSpace::Base,
        };
        let loc_d021 = Location::External {
            addr: Addr(0xD021),
            space: ExternalSpace::Base,
        };
        let loc_d022 = Location::External {
            addr: Addr(0xD022),
            space: ExternalSpace::Base,
        };
        let loc_fb = Location::External {
            addr: Addr(0x00FB),
            space: ExternalSpace::Base,
        };
        let loc_fc = Location::External {
            addr: Addr(0x00FC),
            space: ExternalSpace::Base,
        };
        let loc_fd = Location::External {
            addr: Addr(0x00FD),
            space: ExternalSpace::Base,
        };

        let mut labels: BTreeMap<Location, Vec<Label>> = BTreeMap::new();
        let mut annotations = AnnotationManager::default();

        // 1. Tier 1 (`operand_offset`) referencing `$D021` (`System` "BGCOL0") when `$D021` itself
        //    has an active Tier 2 `address_offset` (`EXTCOL + 1`) — `BGCOL0` is suppressed from the
        //    preamble, so `sym.base == $D021` MUST fall back to `$d021`!
        labels.insert(
            loc_d020,
            vec![Label {
                name: "EXTCOL".to_string(),
                kind: LabelKind::System,
                label_type: LabelType::Predefined,
            }],
        );
        labels.insert(
            loc_d021,
            vec![Label {
                name: "BGCOL0".to_string(),
                kind: LabelKind::System,
                label_type: LabelType::Predefined,
            }],
        );
        annotations.update(loc_d021, |e| {
            e.address_offset = Some(sym_loc(loc_d020, 1, OffsetRadix::Decimal));
        });
        annotations.update(loc_1000, |e| {
            e.operand_offset = Some(sym_loc(loc_d021, 1, OffsetRadix::Decimal));
        });

        assert_eq!(
            resolve_symbolic_label_name(
                loc_1000,
                loc_d022,
                Addr(0xD022),
                &map,
                &labels,
                &settings,
                &annotations,
                None,
                None,
                None,
                ".",
                None,
                OffsetParentheses::Bare,
                |a| format!("${a:04x}"),
            )
            .as_deref(),
            Some("$d021 + 1")
        );
        assert_eq!(
            resolve_target_symbol(
                loc_1000,
                Some(loc_1001),
                &ResolutionTarget::Location(loc_d022),
                Addr(0xD022),
                OffsetAddressing::Absolute,
                &map,
                &labels,
                &settings,
                &annotations,
                None,
                None,
                None,
                None,
                ".",
                None,
                OffsetParentheses::Parenthesized,
                |a| format!("${a:04x}"),
            )
            .label
            .as_deref(),
            Some("($d021 + 1)")
        );

        // 2. Tier 2 (`address_offset`) at `$00FD` referencing `$00FC` (`Auto` "zpa_FC") when `$00FC`
        //    itself has an active Tier 2 `address_offset` (`zp_ptr + 1`) — must fall back to `$fc + 1`!
        labels.insert(
            loc_fb,
            vec![Label {
                name: "zp_ptr".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::UserDefined,
            }],
        );
        labels.insert(
            loc_fc,
            vec![Label {
                name: "zpa_FC".to_string(),
                kind: LabelKind::Auto,
                label_type: LabelType::ZeroPageAbsoluteAddress,
            }],
        );
        annotations.update(loc_fc, |e| {
            e.address_offset = Some(sym_loc(loc_fb, 1, OffsetRadix::Decimal));
        });
        annotations.update(loc_fd, |e| {
            e.address_offset = Some(sym_loc(loc_fc, 1, OffsetRadix::Decimal));
        });

        assert_eq!(
            resolve_symbolic_label_name(
                loc_1010,
                loc_fd,
                Addr(0x00FD),
                &map,
                &labels,
                &settings,
                &annotations,
                None,
                None,
                None,
                ".",
                None,
                OffsetParentheses::Bare,
                |a| format!("${a:02x}"),
            )
            .as_deref(),
            Some("$fc + 1")
        );

        // 3. Defense-in-depth: if `$00FC` also carries an explicit `LabelKind::User` label,
        //    `has_active_address_offset($00FC)` is `false` (`User` > Tier 2), so the defined user
        //    label IS used as the base symbol.
        labels
            .get_mut(&loc_fc)
            .expect("label at $00FC should exist")
            .push(Label {
                name: "ptr_mid".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::UserDefined,
            });
        assert_eq!(
            resolve_symbolic_label_name(
                loc_1010,
                loc_fd,
                Addr(0x00FD),
                &map,
                &labels,
                &settings,
                &annotations,
                None,
                None,
                None,
                ".",
                None,
                OffsetParentheses::Bare,
                |a| format!("${a:02x}"),
            )
            .as_deref(),
            Some("ptr_mid + 1")
        );
    }

    #[test]
    fn test_local_label_numbering_resets_at_region_boundary() {
        use crate::disassembler::{Disassembler, DisassemblyContext};
        use crate::state::{AddressRegion, Assembler, BlockType, RegionId, RegionKind};
        use std::collections::BTreeSet;

        let opcodes = crate::cpu::opcodes();
        let formatter = Disassembler::formatter(Assembler::Tass64);

        // [0..4): Base Space ($0801..=$0804): NOP / NOP / NOP / RTS
        // [4..8): R1 ($0334..=$0337): BNE $0336 / NOP / RTS
        let data = vec![0xEA, 0xEA, 0xEA, 0x60, 0xD0, 0x00, 0xEA, 0x60];
        let block_types = vec![BlockType::Code; data.len()];
        let address_map = AddressMap::try_new(
            Addr(0x0801),
            vec![AddressRegion {
                id: RegionId(1),
                file_start: 4,
                file_end: 8,
                kind: RegionKind::Relocated {
                    runtime_origin: Addr(0x0334),
                },
                name: Some("r1".to_string()),
                pre_label: None,
                disallow_inward: false,
                disallow_outward: false,
            }],
            data.len(),
        )
        .expect("valid R1 address map");

        let mut labels = BTreeMap::new();
        labels.insert(
            Location::Offset(0),
            vec![Label {
                name: "base_sub".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::Subroutine,
            }],
        );
        labels.insert(
            Location::Offset(2),
            vec![Label {
                name: "b_0803".to_string(),
                kind: LabelKind::Auto,
                label_type: LabelType::Branch,
            }],
        );
        // R1.file_start (offset 4) has an Auto label at runtime $0334
        labels.insert(
            Location::Offset(4),
            vec![Label {
                name: "s_0334".to_string(),
                kind: LabelKind::Auto,
                label_type: LabelType::Subroutine,
            }],
        );
        labels.insert(
            Location::Offset(6),
            vec![Label {
                name: "b_0336".to_string(),
                kind: LabelKind::Auto,
                label_type: LabelType::Branch,
            }],
        );

        let mut annotations = AnnotationManager::default();
        // Deliberately pass a stale/straddling end offset `7` to `compute_local_label_names_in_range`
        // to verify hard region boundary clamping prevents Base Space's local label numbering from
        // leaking onto `R1.file_start` (offset 4).
        annotations.update(Location::Offset(0), |e| e.scope = Some(3));

        let locals_clamped = compute_local_label_names_in_range(
            &opcodes,
            &data,
            &address_map,
            &labels,
            &annotations,
            0,
            7,
            formatter,
        );
        assert_eq!(
            locals_clamped.get(&Location::Offset(2)).map(String::as_str),
            Some("l00")
        );
        assert_eq!(
            locals_clamped.get(&Location::Offset(4)),
            None,
            "Base Space scope must never assign an orphaned local label to R1.file_start"
        );
        assert_eq!(locals_clamped.get(&Location::Offset(6)), None);

        // Full disassembly check: R1's first instruction emits `s_0334`, never `l00` / `.l_0334`
        let settings = DocumentSettings {
            assembler: Assembler::Tass64,
            ..Default::default()
        };
        let empty_xrefs = BTreeMap::new();
        let empty_splitters = BTreeSet::new();
        let empty_enums = BTreeMap::new();
        let ctx = DisassemblyContext {
            data: &data,
            block_types: &block_types,
            labels: &labels,
            address_map: &address_map,
            settings: &settings,
            annotations: &annotations,
            cross_refs: &empty_xrefs,
            collapsed_blocks: &[],
            splitters: &empty_splitters,
            scope_ends: annotations.scope_ends_set(),
            enums: &empty_enums,
            user_global_enums: &empty_enums,
            builtin_enums: &empty_enums,
        };
        let lines = Disassembler::new().disassemble_ctx(&ctx);
        let r1_first = lines
            .iter()
            .find(|l| l.file_offset == Some(4))
            .expect("R1 first instruction at offset 4");
        assert_eq!(r1_first.label.as_deref(), Some("s_0334"));

        // Verify ScopeNameMap isolates overlapping overlays at identical runtime $0334 by byte offset.
        let mut scope_map = ScopeNameMap::default();
        scope_map.insert_range(4, 7, "r1_scope".to_string());
        scope_map.insert_range(8, 11, "r2_scope".to_string());
        assert_eq!(scope_map.get(5), Some("r1_scope"));
        assert_eq!(scope_map.get(9), Some("r2_scope"));
    }
}
