//! Shared execution context, cursor anchor restoration, and handler trait for domain actions.

use crate::disassembler::{Disassembler, DisassemblyLine, DisassemblyLineKind};
use crate::error::CoreError;
use crate::event::CoreEvent;
use crate::state::actions::AppAction;
use crate::state::{Addr, AppState, ExternalSpace, Location, RegionId};
use crate::view_state::CoreViewState;
use std::collections::HashSet;

/// Synthetic region/pre-label/equate anchor identity preserved across disassembly rebuilds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AnchorKind {
    PreLabel(RegionId),
    RegionStart(RegionId),
    RegionEnd(RegionId),
    ExternalEquate(Addr, Option<RegionId>),
}

/// Logical anchor for a single disassembly row before a state rebuild.
#[derive(Debug, Clone, Copy)]
struct LineAnchor {
    raw_index: usize,
    location: Option<Location>,
    kind: Option<AnchorKind>,
}

/// Captures and restores disassembly cursor and selection state across disassembly rebuilds.
#[derive(Debug, Clone)]
pub(crate) struct DisassemblyViewAnchor {
    cursor: LineAnchor,
    selection: Option<LineAnchor>,
    selected_ext_locs: Vec<Location>,
}

impl DisassemblyViewAnchor {
    /// Captures the current cursor and optional selection anchors from `state` and `view`.
    #[must_use]
    pub(crate) fn capture(state: &AppState, view: &CoreViewState) -> Self {
        let cursor = capture_line_anchor(state, view.cursor_index);
        let mut selected_ext_locs = Vec::new();

        if view.is_visual_mode || view.selection_start.is_some() {
            let start_idx = view.selection_start.unwrap_or(view.cursor_index);
            let end_idx = view.cursor_index;
            let (min_idx, max_idx) = (start_idx.min(end_idx), start_idx.max(end_idx));
            if let Some(slice) = state.disassembly.get(min_idx..=max_idx) {
                for line in slice {
                    if line.external_label_address.is_some() {
                        selected_ext_locs.push(state.line_location(line));
                    }
                }
            }
        }

        Self {
            cursor,
            selection: view
                .selection_start
                .map(|idx| capture_line_anchor(state, idx)),
            selected_ext_locs,
        }
    }

    /// Re-anchors `view` against the rebuilt `state.disassembly`.
    pub(crate) fn restore(self, state: &AppState, view: &mut CoreViewState) {
        view.cursor_index = resolve_line_anchor(state, self.cursor);

        if let Some(line) = state.disassembly.get(view.cursor_index) {
            let formatter = Disassembler::formatter(state.settings.assembler);
            let total = line.visual_line_counts(state, formatter).total();
            if total == 0 {
                view.sub_cursor_index = 0;
            } else if view.sub_cursor_index >= total {
                view.sub_cursor_index = total - 1;
            }
        } else {
            view.sub_cursor_index = 0;
        }

        if state.disassembly.is_empty() {
            view.scroll_index = 0;
            view.scroll_sub_index = 0;
        } else if view.scroll_index >= state.disassembly.len() {
            view.scroll_index = state.disassembly.len() - 1;
            view.scroll_sub_index = 0;
        } else if let Some(scroll_line) = state.disassembly.get(view.scroll_index) {
            let formatter = Disassembler::formatter(state.settings.assembler);
            let total = scroll_line.visual_line_counts(state, formatter).total();
            if total == 0 {
                view.scroll_sub_index = 0;
            } else if view.scroll_sub_index >= total {
                view.scroll_sub_index = total - 1;
            }
        }

        // Preserve explicit clears performed inside the mutation closure while re-anchoring
        // or clearing any selection that remained active across the rebuild.
        if view.is_visual_mode || view.selection_start.is_some() {
            let any_ext_vanished = if self.selected_ext_locs.is_empty() {
                false
            } else {
                let surviving: HashSet<Location> = state
                    .disassembly
                    .iter()
                    .filter(|l| l.external_label_address.is_some())
                    .map(|l| state.line_location(l))
                    .collect();
                self.selected_ext_locs
                    .iter()
                    .any(|loc| !surviving.contains(loc))
            };
            if any_ext_vanished {
                view.selection_start = None;
                view.is_visual_mode = false;
            } else if let Some(sel_anchor) = self.selection {
                view.selection_start = Some(resolve_line_anchor(state, sel_anchor));
            }
        }
    }
}

/// Captures a [`LineAnchor`] for row `idx` in `state.disassembly`.
#[must_use]
fn capture_line_anchor(state: &AppState, idx: usize) -> LineAnchor {
    let line = state.disassembly.get(idx);
    let kind = line.and_then(|l| match l.kind {
        DisassemblyLineKind::PreLabel(rid) => Some(AnchorKind::PreLabel(rid)),
        DisassemblyLineKind::RegionStart(rid) => Some(AnchorKind::RegionStart(rid)),
        DisassemblyLineKind::RegionEnd(rid) => Some(AnchorKind::RegionEnd(rid)),
        _ => l
            .external_label_address
            .map(|addr| AnchorKind::ExternalEquate(addr, l.region_id)),
    });
    let location = line.and_then(|l| {
        if l.external_label_address.is_some() {
            Some(state.line_location(l))
        } else {
            l.file_offset.map(Location::Offset)
        }
    });
    LineAnchor {
        raw_index: idx,
        location,
        kind,
    }
}

/// Snaps `idx` forward to the next navigable line, or backward when none exists forward.
#[must_use]
fn snap_to_navigable(disassembly: &[DisassemblyLine], idx: usize) -> usize {
    if disassembly.is_empty() {
        return 0;
    }
    let clamped = idx.min(disassembly.len() - 1);
    if disassembly[clamped].is_navigable() {
        return clamped;
    }
    if let Some(rel) = disassembly[clamped..]
        .iter()
        .position(DisassemblyLine::is_navigable)
    {
        return clamped + rel;
    }
    if let Some(prev) = disassembly[..clamped]
        .iter()
        .rposition(DisassemblyLine::is_navigable)
    {
        return prev;
    }
    clamped
}

/// Resolves `anchor` to a navigable row index in the rebuilt `state.disassembly`.
#[must_use]
fn resolve_line_anchor(state: &AppState, anchor: LineAnchor) -> usize {
    let max_idx = state.disassembly.len().saturating_sub(1);
    let candidate = if let Some(kind) = anchor.kind {
        match kind {
            AnchorKind::ExternalEquate(addr, target_rid) => state
                .disassembly
                .iter()
                .position(|l| l.external_label_address == Some(addr) && l.region_id == target_rid)
                .or_else(|| {
                    state.disassembly.iter().position(|l| {
                        l.region_id == target_rid
                            && l.external_label_address.is_some_and(|a| a > addr)
                    })
                })
                .or_else(|| {
                    state.disassembly.iter().rposition(|l| {
                        l.region_id == target_rid
                            && l.external_label_address.is_some_and(|a| a < addr)
                    })
                })
                .or_else(|| {
                    target_rid.and_then(|rid| {
                        state
                            .disassembly
                            .iter()
                            .position(|l| l.kind == DisassemblyLineKind::RegionStart(rid))
                            .or_else(|| {
                                state
                                    .address_map
                                    .region_by_id(rid)
                                    .and_then(|r| state.line_index_containing_offset(r.file_start))
                            })
                    })
                })
                .or_else(|| {
                    state
                        .disassembly
                        .iter()
                        .position(|l| l.external_label_address.is_some_and(|a| a > addr))
                })
                .or_else(|| {
                    state
                        .disassembly
                        .iter()
                        .rposition(|l| l.external_label_address.is_some_and(|a| a < addr))
                })
                .or_else(|| {
                    state
                        .disassembly
                        .iter()
                        .position(|l| !l.bytes.is_empty() || l.is_collapsed)
                })
                .unwrap_or_else(|| anchor.raw_index.min(max_idx)),
            AnchorKind::PreLabel(rid)
            | AnchorKind::RegionStart(rid)
            | AnchorKind::RegionEnd(rid) => {
                let target_kind = match kind {
                    AnchorKind::PreLabel(r) => DisassemblyLineKind::PreLabel(r),
                    AnchorKind::RegionStart(r) => DisassemblyLineKind::RegionStart(r),
                    AnchorKind::RegionEnd(r) => DisassemblyLineKind::RegionEnd(r),
                    AnchorKind::ExternalEquate(..) => unreachable!(),
                };
                state
                    .disassembly
                    .iter()
                    .position(|l| l.kind == target_kind)
                    .or_else(|| {
                        state
                            .disassembly
                            .iter()
                            .position(|l| l.kind == DisassemblyLineKind::RegionStart(rid))
                    })
                    .or_else(|| {
                        state
                            .address_map
                            .region_by_id(rid)
                            .and_then(|r| state.line_index_containing_offset(r.file_start))
                    })
                    .unwrap_or_else(|| anchor.raw_index.min(max_idx))
            }
        }
    } else if let Some(loc) = anchor.location {
        match loc {
            Location::External { addr, space } => {
                let target_rid = match space {
                    ExternalSpace::Base => None,
                    ExternalSpace::Isolated(rid) => Some(rid),
                };
                state
                    .disassembly
                    .iter()
                    .position(|l| {
                        l.external_label_address == Some(addr) && l.region_id == target_rid
                    })
                    .or_else(|| {
                        state
                            .disassembly
                            .iter()
                            .position(|l| l.external_label_address.is_some_and(|a| a > addr))
                    })
                    .or_else(|| {
                        state
                            .disassembly
                            .iter()
                            .rposition(|l| l.external_label_address.is_some_and(|a| a < addr))
                    })
                    .or_else(|| {
                        state
                            .disassembly
                            .iter()
                            .position(|l| !l.bytes.is_empty() || l.is_collapsed)
                    })
                    .unwrap_or_else(|| anchor.raw_index.min(max_idx))
            }
            Location::Offset(off) => state
                .line_index_containing_offset(off)
                .or_else(|| state.line_index_for_location(loc))
                .unwrap_or_else(|| anchor.raw_index.min(max_idx)),
            Location::PreLabel(rid) => state
                .line_index_for_pre_label(rid)
                .unwrap_or_else(|| anchor.raw_index.min(max_idx)),
        }
    } else {
        anchor.raw_index.min(max_idx)
    };
    snap_to_navigable(&state.disassembly, candidate)
}

/// Execution context that domain action handlers use to process an [`AppAction`].
pub struct ActionContext<'app> {
    /// Mutable reference to the persistent application state [`AppState`].
    pub state: &'app mut AppState,
    /// Mutable reference to the transient view state [`CoreViewState`].
    pub view: &'app mut CoreViewState,
    /// Output buffer for emitted [`CoreEvent`] notifications.
    pub events: &'app mut Vec<CoreEvent>,
}

impl ActionContext<'_> {
    /// Preserves the logical cursor position and active selection across state mutations in `f`.
    pub fn preserve_cursor<F>(&mut self, f: F)
    where
        F: FnOnce(&mut Self),
    {
        let anchor = DisassemblyViewAnchor::capture(self.state, self.view);
        f(self);
        anchor.restore(self.state, self.view);
    }
}

/// Trait that each domain-specific action handler implements.
pub trait DomainActionHandler {
    /// Processes `action` within `ctx`.
    ///
    /// Returns `Ok(true)` when this handler processes `action`, or `Ok(false)` when
    /// `action` belongs to another domain handler.
    ///
    /// # Errors
    ///
    /// Returns a [`CoreError`] if action processing fails.
    fn handle_action(
        &self,
        action: &AppAction,
        ctx: &mut ActionContext<'_>,
    ) -> Result<bool, CoreError>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{
        AddressRegion, BlockType, Label, LabelKind, LabelLocality, LabelType, RegionKind,
    };

    #[test]
    fn test_anchor_preserves_external_file_equate_and_stays_in_region_on_vanished_isolated_equate()
    {
        let mut state = AppState::new();
        // Base [0..4): ExternalFile @ $0800 with label `ext_blob`; [4..8): Base code; [8..12): R1 isolated @ $0334 (AD 00 D4 = LDA $D400).
        state
            .load_binary(
                Addr(0x0800),
                vec![
                    0x01, 0x02, 0x03, 0x04, // ExternalFile
                    0x8D, 0x20, 0xD0,
                    0x60, // Base: STA $D020; RTS (creates Base external $D020)
                    0xAD, 0x00, 0xD4,
                    0x60, // R1: LDA $D400; RTS (creates Isolated R1 external $D400)
                ],
            )
            .expect("load fixture");
        state.block_types = vec![
            BlockType::ExternalFile,
            BlockType::ExternalFile,
            BlockType::ExternalFile,
            BlockType::ExternalFile,
            BlockType::Code,
            BlockType::Code,
            BlockType::Code,
            BlockType::Code,
            BlockType::Code,
            BlockType::Code,
            BlockType::Code,
            BlockType::Code,
        ];
        state
            .create_add_region_command(AddressRegion {
                id: RegionId(1),
                file_start: 8,
                file_end: 12,
                kind: RegionKind::Relocated {
                    runtime_origin: Addr(0x0334),
                },
                name: None,
                pre_label: None,
                disallow_inward: false,
                disallow_outward: true,
            })
            .expect("add R1")
            .apply(&mut state);
        state
            .create_set_user_label_command_at(
                Location::Offset(0),
                "ext_blob",
                LabelLocality::Global,
            )
            .expect("label ext_blob")
            .apply(&mut state);
        state.labels.insert(
            Location::external_base(Addr(0xD020)),
            vec![Label {
                name: "border".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::AbsoluteAddress,
            }],
        );
        state.labels.insert(
            Location::external_isolated(Addr(0xD400), RegionId(1)),
            vec![Label {
                name: "r1_sid".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::AbsoluteAddress,
            }],
        );
        state.settings.all_labels = true;
        state.disassemble();

        // 1. Anchor on ExternalFile preamble equate (`ext_blob = $0800`) stays on the equate after rebuild.
        let ext_equate_idx = state
            .disassembly
            .iter()
            .position(|l| {
                l.external_label_address == Some(Addr(0x0800)) && l.mnemonic.contains("ext_blob")
            })
            .expect("ext_blob preamble equate");
        let mut view = CoreViewState::new();
        view.cursor_index = ext_equate_idx;
        let anchor = DisassemblyViewAnchor::capture(&state, &view);
        state.disassemble();
        anchor.restore(&state, &mut view);
        assert_eq!(
            state.disassembly[view.cursor_index].external_label_address,
            Some(Addr(0x0800)),
            "ExternalFile preamble equate anchor must restore to preamble equate, not body offset 0"
        );

        // 2. Anchor on Isolated(R1) equate ($D400) falls back inside R1 when $D400 vanishes, not to Base $D020.
        let iso_idx = state
            .disassembly
            .iter()
            .position(|l| {
                l.external_label_address == Some(Addr(0xD400)) && l.region_id == Some(RegionId(1))
            })
            .expect("Isolated R1 equate");
        view.cursor_index = iso_idx;
        let iso_anchor = DisassemblyViewAnchor::capture(&state, &view);
        state
            .labels
            .remove(&Location::external_isolated(Addr(0xD400), RegionId(1)));
        state.block_types[8..11].fill(BlockType::DataByte);
        state.perform_analysis();
        iso_anchor.restore(&state, &mut view);
        assert_eq!(
            state.disassembly[view.cursor_index].region_id,
            Some(RegionId(1)),
            "vanished Isolated(R1) equate must fall back inside R1, not jump to Base external $D020"
        );
    }
}
