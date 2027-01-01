//! Shared per-[`DisassemblyLine`] semantic lowering, formatting geometry, and sub-cursor mapping.

use super::engine::Disassembler;
use super::formatter::Formatter;
use super::symbols;
use crate::cpu::Opcode;
use crate::state::{Addr, AppState, Label, LabelType, Location, RegionId, RegionKind};

/// Column width (`20`) reserved for inline labels before the instruction mnemonic column.
///
/// Labels whose formatted definition (`formatter.format_label_definition(name)`) has length
/// `>= LABEL_COLUMN_WIDTH` wrap onto their own preceding visual line ([`LabelPlacement::OwnLine`]).
/// This constant must match `.cc .il { width: 20ch }` and `.cc > .mn:first-child { padding-left: 20ch }`
/// in the HTML exporter CSS.
pub const LABEL_COLUMN_WIDTH: usize = 20;

/// Column width (`40`) for the `name = $value` portion of equate and mid-instruction relative
/// label definition lines in the batch ASM and HTML exporters.
///
/// This constant must match `.cc.as .lb { min-width: 40ch }` in the HTML exporter CSS.
pub const DEFINITION_COLUMN_WIDTH: usize = 40;

/// Column width (`40`) for the `label + mnemonic + operand` portion of instruction lines
/// before the separating space that precedes a trailing side comment.
pub const INSTRUCTION_COLUMN_WIDTH: usize = 40;

/// Total horizontal column width (`41`) of the code region (`INSTRUCTION_COLUMN_WIDTH + 1`)
/// before a side comment prefix (`;` or `//`) begins.
///
/// In the TUI disassembly renderer, normal instruction rows occupy `20` (label) + `6` (`"{:<5} "`
/// mnemonic) + `15` (operand) = `41` columns before the side comment. Padding mid-instruction
/// relative labels and external equates to `CODE_COLUMN_WIDTH` aligns trailing cross-reference
/// and side comments at column `41` across all row kinds.
pub const CODE_COLUMN_WIDTH: usize = INSTRUCTION_COLUMN_WIDTH + 1;

/// Canonical virtual mnemonic (`"{splitter}"`) for block splitter rows in [`DisassemblyLine`].
pub const SPLITTER_MNEMONIC: &str = "{splitter}";

/// High-level semantic classification of a [`DisassemblyLine`].
///
/// Stored explicitly on [`DisassemblyLine::kind`] at construction time, replacing ad-hoc string
/// and `$0000` heuristics across the exporter IR, search engine, action handlers, and TUI
/// disassembly renderer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisassemblyLineKind {
    /// Blank separator line (`bytes`, `mnemonic`, `label`, `comment`, and `line_comment` are all empty).
    Blank,
    /// Virtual block splitter marker (`mnemonic == SPLITTER_MNEMONIC`).
    Splitter,
    /// Collapsed block summary row (`is_collapsed == true`).
    CollapsedBlock,
    /// External label equate definition (`external_label_address == Some(addr)`).
    ExternalEquate(Addr),
    /// Preamble enum definition line emitted when `settings.all_labels` is active.
    EnumDefinition,
    /// Unindented lexical scope delimiter (`{` or `}` in `KickAssembler`).
    ScopeDelimiter,
    /// Scoped zero-page variable equate emitted at the top of a lexical scope (for example, `src_ptr = $fb`).
    ScopeVariable(Addr),
    /// Full-line comment or assembler header directive stored inside `mnemonic`.
    HeaderComment,
    /// Opening pseudo-PC directive for an explicit [`AddressRegion`](crate::state::AddressRegion).
    RegionStart(RegionId),
    /// Closing pseudo-PC directive for an explicit [`AddressRegion`](crate::state::AddressRegion).
    RegionEnd(RegionId),
    /// Physical storage `PreLabel` emitted immediately before a relocated region's pseudo-PC directive.
    PreLabel(RegionId),
    /// Standard instruction or data directive row (including standalone `line_comment` carriers).
    Instruction,
}

/// Placement of a label on an instruction or directive line relative to the
/// mnemonic column ([`LABEL_COLUMN_WIDTH`] = `20`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LabelPlacement {
    /// The line has no label, or is an external equate row whose label is embedded in `mnemonic`.
    None,
    /// The formatted label (for example, `main_loop:`) is shorter than [`LABEL_COLUMN_WIDTH`]
    /// (`20` characters) and fits inline to the left of the mnemonic.
    Inline,
    /// The formatted label reaches `20` characters or sits on an unindented scope delimiter (`{` or `}`).
    /// It wraps onto a dedicated visual row above the instruction.
    OwnLine,
}

/// Resolved mid-instruction relative label (`label = * + offset`) for an
/// intermediate byte within a multi-byte [`DisassemblyLine`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MidInstructionLabel {
    /// Exact 6502 address of the intermediate byte (`line.address + offset`).
    pub address: Addr,
    /// Highest-priority resolved label name at `address`.
    pub name: String,
    /// Semantic [`LabelType`] of the resolved label.
    pub label_type: LabelType,
    /// Byte offset from `line.address` (`1..line.bytes.len()`).
    pub offset: usize,
}

impl MidInstructionLabel {
    /// Formats this mid-instruction relative label definition using `formatter`.
    ///
    /// Applies [`Formatter::local_label_prefix`] when
    /// `self.label_type == LabelType::LocalUserDefined` and `!self.name.starts_with(prefix)`.
    #[must_use]
    pub fn format_definition(&self, formatter: &dyn Formatter) -> String {
        let effective_name = symbols::apply_local_prefix(
            &self.name,
            self.label_type,
            formatter.local_label_prefix(),
        );
        formatter.format_relative_label(&effective_name, self.offset)
    }
}

/// Breakdown of visual sub-lines occupied by a single [`DisassemblyLine`].
///
/// Visual sub-lines order top-to-bottom as:
///
/// 1. `0..labels`: Mid-instruction relative label definitions (`* + 1`, and so on).
/// 2. `labels..labels + comments`: Full-line `line_comment` rows.
/// 3. `labels + comments` (only when `instruction == 2`): Standalone [`LabelPlacement::OwnLine`] label row.
/// 4. [`Self::opcode_sub_index()`]: The main instruction, directive, splitter, or scope row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VisualLineCounts {
    /// Number of mid-instruction relative label lines (`0..labels`).
    pub labels: usize,
    /// Number of full-line comment lines (`labels..labels + comments`).
    pub comments: usize,
    /// Number of instruction lines (`1` normally, or `2` when [`LabelPlacement::OwnLine`] holds).
    pub instruction: usize,
}

impl VisualLineCounts {
    /// Total number of visual rows occupied by this [`DisassemblyLine`].
    #[must_use]
    pub const fn total(&self) -> usize {
        self.labels + self.comments + self.instruction
    }

    /// Returns `true` when the line's label wraps onto its own dedicated visual row
    /// above the opcode or directive row (`instruction == 2`).
    #[must_use]
    pub const fn has_own_line_label(&self) -> bool {
        self.instruction > 1
    }

    /// Sub-line index of the standalone own-line label row (`labels + comments`), if present.
    #[must_use]
    pub const fn own_line_label_sub_index(&self) -> Option<usize> {
        if self.instruction > 1 {
            Some(self.labels + self.comments)
        } else {
            None
        }
    }

    /// Sub-line index of the main opcode, directive, splitter, or scope row.
    ///
    /// Unlike `self.labels + self.comments` (which points at the standalone label row
    /// when `self.instruction == 2`), `opcode_sub_index()` always points at the row
    /// containing the mnemonic and bytes (`self.total().saturating_sub(1)`).
    #[must_use]
    pub const fn opcode_sub_index(&self) -> usize {
        self.total().saturating_sub(1)
    }
}

/// One decoded instruction, data directive, equate, scope delimiter, or virtual marker line
/// produced by the disassembler pipeline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisassemblyLine {
    /// Base 6502 memory address of this line (or [`Addr::ZERO`] for preamble equates and enums).
    pub address: Addr,
    /// Raw machine bytes covered by this instruction or data directive.
    pub bytes: Vec<u8>,
    /// Formatted instruction mnemonic, assembler directive, equate text, or [`SPLITTER_MNEMONIC`].
    pub mnemonic: String,
    /// Formatted instruction or directive operand string.
    pub operand: String,
    /// Trailing side comment text (including user/system side comments and formatted cross-references).
    pub comment: String,
    /// Optional multi-line block comment rendered on dedicated sub-rows above the instruction.
    pub line_comment: Option<String>,
    /// Unformatted symbol name attached to `address`, if any.
    pub label: Option<String>,
    /// Decoded MOS 6502/6510 [`Opcode`] metadata when this line represents a code instruction.
    pub opcode: Option<Opcode>,
    /// Whether the TUI and HTML renderers show raw hex `bytes` in the byte column.
    pub show_bytes: bool,
    /// Resolved control-flow target address for branches and jumps.
    pub target_address: Option<Addr>,
    /// Target address for preamble external label equate rows (`label = $addr`).
    pub external_label_address: Option<Addr>,
    /// Whether this row is a single-line summary of a collapsed memory range.
    pub is_collapsed: bool,
    /// Explicit semantic classification of this line.
    pub kind: DisassemblyLineKind,
    /// Byte offset in `AppState::raw_data` for body lines backed by binary bytes (`None` for
    /// preamble equates/enums and virtual region/scope/splitter delimiters).
    pub file_offset: Option<usize>,
    /// Enclosing [`RegionId`] when this line belongs to or opens/closes an
    /// [`AddressRegion`](crate::state::AddressRegion).
    pub region_id: Option<RegionId>,
}

/// Output produced by disassembling a single instruction or contiguous data block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisassembledChunk {
    /// Number of raw input bytes consumed from `ctx.data`.
    pub bytes_consumed: usize,
    /// Visual disassembly lines emitted for the consumed bytes.
    pub lines: Vec<DisassemblyLine>,
}

impl DisassemblyLine {
    /// Iterates over resolved mid-instruction labels at intermediate byte offsets (`1..self.bytes.len()`),
    /// resolving via `self.file_offset` and suppressing intermediate offsets bound to an active
    /// Tier 2 `address_offset`.
    fn iter_mid_instruction_labels<'app>(
        &'app self,
        state: &'app AppState,
    ) -> impl Iterator<Item = (usize, Addr, &'app Label)> + 'app {
        let is_non_addressable = self
            .region_id
            .and_then(|rid| state.address_map.region_by_id(rid))
            .is_some_and(|r| matches!(r.kind, RegionKind::NonAddressable));
        let base_offset = self.file_offset.unwrap_or(0);
        let max_offset = if self.external_label_address.is_some()
            || self.file_offset.is_none()
            || is_non_addressable
            || !matches!(self.kind, DisassemblyLineKind::Instruction)
            || self.bytes.len() <= 1
        {
            1
        } else {
            self.bytes.len()
        };
        let range_start = Location::Offset(base_offset.saturating_add(1));
        let range_end = Location::Offset(base_offset.saturating_add(max_offset));
        state
            .labels
            .range(range_start..range_end)
            .filter_map(move |(loc, label_vec)| {
                let Location::Offset(mid_offset) = *loc else {
                    return None;
                };
                let offset = mid_offset.checked_sub(base_offset)?;
                let mid_addr = state.address_map.offset_to_addr(mid_offset)?;
                // Defense-in-depth when `auto_analyze == false`: never emit `label = * + offset`
                // for an intermediate byte whose label is suppressed by Tier 2 `address_offset`.
                if symbols::has_active_address_offset(
                    *loc,
                    &state.labels,
                    &state.annotations,
                    &state.address_map,
                ) {
                    return None;
                }
                let label = symbols::resolve_label(label_vec, mid_addr.0, &state.settings)?;
                Some((offset, mid_addr, label))
            })
    }

    /// Returns `true` if this line is a virtual `{splitter}` marker ([`SPLITTER_MNEMONIC`]).
    #[must_use]
    pub fn is_splitter(&self) -> bool {
        self.kind == DisassemblyLineKind::Splitter
    }

    /// Returns `true` if this line is a preamble enum definition line emitted when
    /// `settings.all_labels` is active.
    #[must_use]
    pub fn is_enum_definition(&self, _comment_prefix: &str) -> bool {
        self.kind == DisassemblyLineKind::EnumDefinition
    }

    /// Returns `true` if this line is an unindented lexical scope delimiter (`{` or `}`),
    /// excluding enum definitions and [`DisassemblyLineKind::RegionEnd`] closing braces.
    #[must_use]
    pub fn is_unindented_scope(&self, _comment_prefix: &str) -> bool {
        self.kind == DisassemblyLineKind::ScopeDelimiter
    }

    /// Returns `true` if the cursor can land on this line in the interactive disassembly view.
    #[must_use]
    pub fn is_navigable(&self) -> bool {
        !self.bytes.is_empty()
            || self.is_collapsed
            || self.label.is_some()
            || !self.mnemonic.is_empty()
            || matches!(
                self.kind,
                DisassemblyLineKind::RegionStart(_)
                    | DisassemblyLineKind::RegionEnd(_)
                    | DisassemblyLineKind::PreLabel(_)
            )
    }

    /// Returns the explicit semantic [`DisassemblyLineKind`] of this line.
    #[must_use]
    pub fn classify_kind(&self, _comment_prefix: &str) -> DisassemblyLineKind {
        self.kind
    }

    /// Returns the formatted label definition string (`formatter.format_label_definition`)
    /// if this line has a non-empty label.
    #[must_use]
    pub fn formatted_label(&self, formatter: &dyn Formatter) -> Option<String> {
        let label = self.label.as_deref().filter(|l| !l.is_empty())?;
        Some(formatter.format_label_definition(label))
    }

    /// Computes how this line's label (if any) sits relative to the mnemonic column
    /// under `formatter`.
    #[must_use]
    pub fn label_placement(&self, formatter: &dyn Formatter) -> LabelPlacement {
        // External equate rows embed their label inside `mnemonic` (`name = $addr`) and
        // never render a separate label column.
        if self.external_label_address.is_some() {
            return LabelPlacement::None;
        }
        let Some(formatted) = self.formatted_label(formatter) else {
            return LabelPlacement::None;
        };
        if matches!(self.kind, DisassemblyLineKind::PreLabel(_)) {
            return LabelPlacement::Inline;
        }
        // Measure the formatted label (which includes `:` in `ca65` and `KickAssembler`)
        // and force `OwnLine` on unindented `{` / `}` scope delimiters.
        if formatted.len() >= LABEL_COLUMN_WIDTH
            || self.is_unindented_scope(formatter.comment_prefix())
        {
            LabelPlacement::OwnLine
        } else {
            LabelPlacement::Inline
        }
    }

    /// Counts how many intermediate byte addresses (`1..self.bytes.len()`) have a
    /// resolved mid-instruction label in `state` without heap allocation.
    #[must_use]
    pub fn mid_instruction_label_count(&self, state: &AppState) -> usize {
        self.iter_mid_instruction_labels(state).count()
    }

    /// Resolves all mid-instruction labels (`offset` in `1..self.bytes.len()`)
    /// using [`symbols::resolve_label`], delegating to [`Self::mid_instruction_labels_with_formatter`]
    /// with `state.formatter()`.
    #[must_use]
    pub fn mid_instruction_labels(&self, state: &AppState) -> Vec<MidInstructionLabel> {
        self.mid_instruction_labels_with_formatter(state, state.formatter().as_ref())
    }

    /// Resolves all mid-instruction labels (`offset` in `1..self.bytes.len()`)
    /// using [`symbols::resolve_label`], substituting scoped local label names (`l00`, etc.)
    /// when `formatter.supports_scopes()` and the mid-instruction byte lies strictly inside an
    /// enclosing scope.
    #[must_use]
    pub fn mid_instruction_labels_with_formatter(
        &self,
        state: &AppState,
        formatter: &dyn Formatter,
    ) -> Vec<MidInstructionLabel> {
        let mut labels: Vec<MidInstructionLabel> = self
            .iter_mid_instruction_labels(state)
            .map(|(offset, address, label)| MidInstructionLabel {
                address,
                name: label.name.clone(),
                label_type: label.label_type,
                offset,
            })
            .collect();

        if !labels.is_empty()
            && formatter.supports_scopes()
            && let Some(base_offset) = self.file_offset
            && let Some(scope) = state.enclosing_scope_for_offset(base_offset)
        {
            let clamped_end = scope.end.min(state.raw_data.len().saturating_sub(1));
            let local_map = symbols::compute_local_label_names_in_range(
                &state.disassembler.opcodes,
                &state.raw_data,
                &state.address_map,
                &state.labels,
                &state.annotations,
                scope.start,
                clamped_end,
                formatter,
            );
            for mid in &mut labels {
                let mid_offset = base_offset + mid.offset;
                if mid_offset > scope.start && mid_offset <= clamped_end {
                    let mid_loc = Location::Offset(mid_offset);
                    if let Some(local_name) = local_map.get(&mid_loc) {
                        mid.name.clone_from(local_name);
                    }
                }
            }
        }

        labels
    }

    /// Computes the visual sub-line counts for this line under `formatter`.
    #[must_use]
    pub fn visual_line_counts(
        &self,
        state: &AppState,
        formatter: &dyn Formatter,
    ) -> VisualLineCounts {
        if self.external_label_address.is_some() {
            return VisualLineCounts {
                labels: 0,
                comments: 0,
                instruction: 1,
            };
        }
        let labels = self.mid_instruction_label_count(state);
        let comments = self.line_comment.as_ref().map_or(0, |c| c.lines().count());
        let instruction = match self.label_placement(formatter) {
            LabelPlacement::OwnLine => 2,
            LabelPlacement::None | LabelPlacement::Inline => 1,
        };
        VisualLineCounts {
            labels,
            comments,
            instruction,
        }
    }

    /// Maps a visual `sub_index` back to the specific 6502 [`Addr`] it represents.
    ///
    /// When `sub_index` points to a mid-instruction relative label row (`0..labels`), this
    /// method returns that intermediate byte's [`Addr`]. Otherwise it returns
    /// `self.external_label_address.unwrap_or(self.address)`.
    #[must_use]
    pub fn address_at_sub_index(&self, state: &AppState, sub_index: usize) -> Addr {
        let base_addr = self.external_label_address.unwrap_or(self.address);
        self.iter_mid_instruction_labels(state)
            .nth(sub_index)
            .map_or(base_addr, |(_, mid_addr, _)| mid_addr)
    }

    /// Maps a visual `sub_index` back to its canonical [`Location`].
    ///
    /// When `sub_index` points to a mid-instruction relative label row (`0..labels`), returns
    /// `Location::Offset(line_offset + rel_offset)` when backed by binary storage.
    #[must_use]
    pub fn location_at_sub_index(&self, state: &AppState, sub_index: usize) -> Location {
        if let Some((rel_offset, mid_addr, _)) =
            self.iter_mid_instruction_labels(state).nth(sub_index)
        {
            if let Some(base_off) = self.file_offset {
                return Location::Offset(base_off.saturating_add(rel_offset));
            }
            return state.addr_to_location_fallback(mid_addr);
        }
        state.line_location(self)
    }

    /// Maps a target [`Addr`] within this line to its visual sub-line index.
    ///
    /// - If `target_addr` matches a resolved mid-instruction label (`self.address + offset`),
    ///   returns that mid-instruction label's sub-line index (`0..labels`).
    /// - Otherwise returns [`VisualLineCounts::opcode_sub_index()`], pointing at the opcode,
    ///   directive, collapsed block, or equate row.
    #[must_use]
    pub fn sub_index_for_address(&self, state: &AppState, target_addr: Addr) -> usize {
        if let Some(sub_index) = self
            .iter_mid_instruction_labels(state)
            .position(|(_, mid_addr, _)| mid_addr == target_addr)
        {
            return sub_index;
        }
        let formatter = Disassembler::formatter(state.settings.assembler);
        self.visual_line_counts(state, formatter).opcode_sub_index()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{Assembler, Label, LabelKind};

    fn make_base_line() -> DisassemblyLine {
        DisassemblyLine {
            address: Addr(0x1000),
            bytes: vec![0xA9, 0x00],
            mnemonic: "LDA".to_string(),
            operand: "#$00".to_string(),
            comment: String::new(),
            line_comment: None,
            label: None,
            opcode: None,
            show_bytes: true,
            target_address: None,
            external_label_address: None,
            is_collapsed: false,
            kind: DisassemblyLineKind::Instruction,
            file_offset: Some(0),
            region_id: None,
        }
    }

    #[test]
    fn test_column_width_and_splitter_constants() {
        assert_eq!(LABEL_COLUMN_WIDTH, 20);
        assert_eq!(DEFINITION_COLUMN_WIDTH, 40);
        assert_eq!(INSTRUCTION_COLUMN_WIDTH, 40);
        assert_eq!(CODE_COLUMN_WIDTH, 41);
        assert_eq!(SPLITTER_MNEMONIC, "{splitter}");
    }

    #[test]
    fn test_classify_kind_all_variants_and_edge_cases() {
        // 1. ExternalEquate
        let mut ext_line = make_base_line();
        ext_line.address = Addr::ZERO;
        ext_line.bytes.clear();
        ext_line.mnemonic = "border = $d020".to_string();
        ext_line.external_label_address = Some(Addr(0xD020));
        ext_line.kind = DisassemblyLineKind::ExternalEquate(Addr(0xD020));
        ext_line.file_offset = None;
        assert_eq!(
            ext_line.classify_kind(";"),
            DisassemblyLineKind::ExternalEquate(Addr(0xD020))
        );
        assert!(ext_line.is_navigable());

        // 2. CollapsedBlock
        let mut collapsed_line = make_base_line();
        collapsed_line.bytes.clear();
        collapsed_line.is_collapsed = true;
        collapsed_line.mnemonic = "; Collapsed [1000-1010]".to_string();
        collapsed_line.kind = DisassemblyLineKind::CollapsedBlock;
        assert_eq!(
            collapsed_line.classify_kind(";"),
            DisassemblyLineKind::CollapsedBlock
        );
        assert!(collapsed_line.is_navigable());

        // 3. Splitter
        let mut splitter_line = make_base_line();
        splitter_line.bytes.clear();
        splitter_line.mnemonic = SPLITTER_MNEMONIC.to_string();
        splitter_line.kind = DisassemblyLineKind::Splitter;
        splitter_line.file_offset = None;
        assert!(splitter_line.is_splitter());
        assert_eq!(
            splitter_line.classify_kind(";"),
            DisassemblyLineKind::Splitter
        );
        assert!(splitter_line.is_navigable());

        // 4. EnumDefinition vs ScopeDelimiter
        let mut kick_enum_close = make_base_line();
        kick_enum_close.address = Addr::ZERO;
        kick_enum_close.bytes.clear();
        kick_enum_close.mnemonic = "}".to_string();
        kick_enum_close.kind = DisassemblyLineKind::EnumDefinition;
        kick_enum_close.file_offset = None;
        assert!(kick_enum_close.is_enum_definition("//"));
        assert!(!kick_enum_close.is_unindented_scope("//"));
        assert_eq!(
            kick_enum_close.classify_kind("//"),
            DisassemblyLineKind::EnumDefinition
        );

        let mut scope_open = make_base_line();
        scope_open.address = Addr(0x1000);
        scope_open.bytes.clear();
        scope_open.mnemonic = "{".to_string();
        scope_open.kind = DisassemblyLineKind::ScopeDelimiter;
        scope_open.file_offset = None;
        assert!(!scope_open.is_enum_definition("//"));
        assert!(scope_open.is_unindented_scope("//"));
        assert_eq!(
            scope_open.classify_kind("//"),
            DisassemblyLineKind::ScopeDelimiter
        );

        let mut scope_close = scope_open.clone();
        scope_close.mnemonic = "}".to_string();
        assert!(!scope_close.is_enum_definition("//"));
        assert!(scope_close.is_unindented_scope("//"));
        assert_eq!(
            scope_close.classify_kind("//"),
            DisassemblyLineKind::ScopeDelimiter
        );

        // 5. HeaderComment
        let mut header_comment = make_base_line();
        header_comment.bytes.clear();
        header_comment.mnemonic = "; Header".to_string();
        header_comment.kind = DisassemblyLineKind::HeaderComment;
        header_comment.file_offset = None;
        assert_eq!(
            header_comment.classify_kind(";"),
            DisassemblyLineKind::HeaderComment
        );
        assert!(header_comment.is_navigable());

        // 6. Blank vs line_comment
        let mut blank_line = make_base_line();
        blank_line.bytes.clear();
        blank_line.mnemonic.clear();
        blank_line.operand.clear();
        blank_line.comment.clear();
        blank_line.label = None;
        blank_line.line_comment = None;
        blank_line.kind = DisassemblyLineKind::Blank;
        blank_line.file_offset = None;
        assert_eq!(blank_line.classify_kind(";"), DisassemblyLineKind::Blank);
        assert!(!blank_line.is_navigable());

        let mut comment_only_line = blank_line.clone();
        comment_only_line.kind = DisassemblyLineKind::Instruction;
        comment_only_line.line_comment = Some("standalone comment".to_string());
        assert_eq!(
            comment_only_line.classify_kind(";"),
            DisassemblyLineKind::Instruction
        );

        // 7. Standard Instruction
        let inst_line = make_base_line();
        assert_eq!(
            inst_line.classify_kind(";"),
            DisassemblyLineKind::Instruction
        );
        assert!(inst_line.is_navigable());
    }

    #[test]
    fn test_label_placement_19_char_boundary_and_scope_delimiters() {
        let tass = Disassembler::formatter(Assembler::Tass64);
        let acme = Disassembler::formatter(Assembler::Acme);
        let ca65 = Disassembler::formatter(Assembler::Ca65);
        let kick = Disassembler::formatter(Assembler::Kick);

        // No label or empty label
        let mut line = make_base_line();
        assert_eq!(line.formatted_label(tass), None);
        assert_eq!(line.label_placement(tass), LabelPlacement::None);

        line.label = Some(String::new());
        assert_eq!(line.formatted_label(tass), None);
        assert_eq!(line.label_placement(tass), LabelPlacement::None);

        // ExternalEquate with long label -> LabelPlacement::None
        let mut ext_line = make_base_line();
        ext_line.external_label_address = Some(Addr(0xD020));
        ext_line.label = Some("very_long_external_label_name".to_string());
        assert_eq!(ext_line.label_placement(tass), LabelPlacement::None);
        assert_eq!(ext_line.label_placement(ca65), LabelPlacement::None);

        // 19-character label ("nineteen_char_label", raw length 19)
        line.label = Some("nineteen_char_label".to_string());
        assert_eq!("nineteen_char_label".len(), 19);
        assert_eq!(
            line.formatted_label(tass).as_deref(),
            Some("nineteen_char_label")
        );
        assert_eq!(line.label_placement(tass), LabelPlacement::Inline);
        assert_eq!(line.label_placement(acme), LabelPlacement::Inline);

        assert_eq!(
            line.formatted_label(ca65).as_deref(),
            Some("nineteen_char_label:")
        );
        assert_eq!(line.label_placement(ca65), LabelPlacement::OwnLine);
        assert_eq!(line.label_placement(kick), LabelPlacement::OwnLine);

        // 20-character label ("twenty_char_label_xx", raw length 20)
        line.label = Some("twenty_char_label_xx".to_string());
        assert_eq!("twenty_char_label_xx".len(), 20);
        for fmt in [tass, acme, ca65, kick] {
            assert_eq!(line.label_placement(fmt), LabelPlacement::OwnLine);
        }

        // Named scope delimiter (`{` at $1000 with short label `my_scope`)
        let mut scope_line = make_base_line();
        scope_line.address = Addr(0x1000);
        scope_line.bytes.clear();
        scope_line.mnemonic = "{".to_string();
        scope_line.label = Some("my_scope".to_string());
        scope_line.kind = DisassemblyLineKind::ScopeDelimiter;
        scope_line.file_offset = None;
        assert_eq!(scope_line.label_placement(kick), LabelPlacement::OwnLine);
    }

    #[test]
    fn test_mid_instruction_label_format_definition_local_prefix_and_dedup() {
        let tass = Disassembler::formatter(Assembler::Tass64);
        let acme = Disassembler::formatter(Assembler::Acme);
        let ca65 = Disassembler::formatter(Assembler::Ca65);
        let kick = Disassembler::formatter(Assembler::Kick);

        // LocalUserDefined without leading prefix
        let mid_local = MidInstructionLabel {
            address: Addr(0x1001),
            name: "loop".to_string(),
            label_type: LabelType::LocalUserDefined,
            offset: 1,
        };
        assert_eq!(mid_local.format_definition(tass), "_loop =*+$01");
        assert_eq!(mid_local.format_definition(acme), ".loop =*+$01");
        assert_eq!(mid_local.format_definition(ca65), "@loop =*+$01");
        assert_eq!(mid_local.format_definition(kick), ".label loop = * + 1");

        // LocalUserDefined with existing leading prefix must not double-prefix
        let mid_tass_prefixed = MidInstructionLabel {
            address: Addr(0x1001),
            name: "_loop".to_string(),
            label_type: LabelType::LocalUserDefined,
            offset: 1,
        };
        assert_eq!(mid_tass_prefixed.format_definition(tass), "_loop =*+$01");

        let mid_acme_prefixed = MidInstructionLabel {
            address: Addr(0x1001),
            name: ".loop".to_string(),
            label_type: LabelType::LocalUserDefined,
            offset: 1,
        };
        assert_eq!(mid_acme_prefixed.format_definition(acme), ".loop =*+$01");

        let mid_ca65_prefixed = MidInstructionLabel {
            address: Addr(0x1001),
            name: "@loop".to_string(),
            label_type: LabelType::LocalUserDefined,
            offset: 1,
        };
        assert_eq!(mid_ca65_prefixed.format_definition(ca65), "@loop =*+$01");

        // UserDefined (non-local) never prepends local prefix
        let mid_global = MidInstructionLabel {
            address: Addr(0x1001),
            name: "loop".to_string(),
            label_type: LabelType::UserDefined,
            offset: 1,
        };
        assert_eq!(mid_global.format_definition(tass), "loop =*+$01");
        assert_eq!(mid_global.format_definition(acme), "loop =*+$01");
        assert_eq!(mid_global.format_definition(ca65), "loop =*+$01");

        // Priority resolution: 2 labels at $1001 (Auto + User) -> resolves to 1 winning User label
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        state.raw_data = vec![0x4C, 0x00, 0x20];
        let loc_1001 = Location::Offset(1);
        state.labels.insert(
            loc_1001,
            vec![
                Label {
                    name: "a1001".to_string(),
                    kind: LabelKind::Auto,
                    label_type: LabelType::AbsoluteAddress,
                },
                Label {
                    name: "user_mid".to_string(),
                    kind: LabelKind::User,
                    label_type: LabelType::UserDefined,
                },
            ],
        );

        let mut line = make_base_line();
        line.bytes = vec![0x4C, 0x00, 0x20];
        assert_eq!(line.mid_instruction_label_count(&state), 1);
        assert_eq!(
            line.mid_instruction_labels(&state),
            vec![MidInstructionLabel {
                address: Addr(0x1001),
                name: "user_mid".to_string(),
                label_type: LabelType::UserDefined,
                offset: 1,
            }]
        );
    }

    #[test]
    fn test_visual_line_counts_and_sub_index_helpers() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        state.raw_data = vec![0x4C, 0x00, 0x20];
        let loc_1001 = Location::Offset(1);
        state.labels.insert(
            loc_1001,
            vec![Label {
                name: "mid1".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::UserDefined,
            }],
        );

        let mut line = make_base_line();
        line.bytes = vec![0x4C, 0x00, 0x20];
        line.label = Some("nineteen_char_label".to_string());
        line.line_comment = Some("comment 1\ncomment 2".to_string());

        let tass = Disassembler::formatter(Assembler::Tass64);
        let acme = Disassembler::formatter(Assembler::Acme);
        let ca65 = Disassembler::formatter(Assembler::Ca65);
        let kick = Disassembler::formatter(Assembler::Kick);

        for fmt in [tass, acme] {
            let counts = line.visual_line_counts(&state, fmt);
            assert_eq!(
                counts,
                VisualLineCounts {
                    labels: 1,
                    comments: 2,
                    instruction: 1,
                }
            );
            assert_eq!(counts.total(), 4);
            assert!(!counts.has_own_line_label());
            assert_eq!(counts.own_line_label_sub_index(), None);
            assert_eq!(counts.opcode_sub_index(), 3);
        }

        for fmt in [ca65, kick] {
            let counts = line.visual_line_counts(&state, fmt);
            assert_eq!(
                counts,
                VisualLineCounts {
                    labels: 1,
                    comments: 2,
                    instruction: 2,
                }
            );
            assert_eq!(counts.total(), 5);
            assert!(counts.has_own_line_label());
            assert_eq!(counts.own_line_label_sub_index(), Some(3));
            assert_eq!(counts.opcode_sub_index(), 4);
        }

        // ExternalEquate line with line_comment -> { labels: 0, comments: 0, instruction: 1 }
        let mut ext_line = line;
        ext_line.external_label_address = Some(Addr(0xD020));
        ext_line.kind = DisassemblyLineKind::ExternalEquate(Addr(0xD020));
        ext_line.file_offset = None;
        let ext_counts = ext_line.visual_line_counts(&state, ca65);
        assert_eq!(
            ext_counts,
            VisualLineCounts {
                labels: 0,
                comments: 0,
                instruction: 1,
            }
        );
        assert_eq!(ext_counts.opcode_sub_index(), 0);
    }

    #[test]
    fn test_address_at_sub_index_and_get_sub_index_for_address_roundtrip() {
        let mut state = AppState::new();
        state.set_origin(Addr(0x1000));
        state.raw_data = vec![0x4C, 0x00, 0x20];
        state.settings.assembler = Assembler::Ca65;
        let loc_1001 = Location::Offset(1);
        state.labels.insert(
            loc_1001,
            vec![Label {
                name: "mid_target".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::UserDefined,
            }],
        );

        let mut line = make_base_line();
        line.address = Addr(0x1000);
        line.bytes = vec![0x4C, 0x00, 0x20];
        line.line_comment = Some("c1\nc2".to_string());
        line.label = Some("nineteen_char_label".to_string());

        // Visual sub-lines in Ca65:
        // 0: mid-instruction label ($1001)
        // 1: comment "c1"
        // 2: comment "c2"
        // 3: OwnLine label ("nineteen_char_label:")
        // 4: opcode row ($1000)
        assert_eq!(line.address_at_sub_index(&state, 0), Addr(0x1001));
        assert_eq!(line.address_at_sub_index(&state, 1), Addr(0x1000));
        assert_eq!(line.address_at_sub_index(&state, 3), Addr(0x1000));
        assert_eq!(line.address_at_sub_index(&state, 4), Addr(0x1000));

        assert_eq!(line.sub_index_for_address(&state, Addr(0x1001)), 0);
        assert_eq!(line.sub_index_for_address(&state, Addr(0x1000)), 4);
        assert_eq!(line.sub_index_for_address(&state, Addr(0x1002)), 4);

        // ExternalEquate line
        let mut ext_line = make_base_line();
        ext_line.address = Addr::ZERO;
        ext_line.bytes.clear();
        ext_line.external_label_address = Some(Addr(0xD020));
        ext_line.kind = DisassemblyLineKind::ExternalEquate(Addr(0xD020));
        ext_line.file_offset = None;
        assert_eq!(ext_line.address_at_sub_index(&state, 0), Addr(0xD020));
        assert_eq!(ext_line.sub_index_for_address(&state, Addr(0xD020)), 0);
    }

    #[test]
    fn test_disassembly_line_zero_page_region_not_enum_or_scope() {
        use crate::state::{AddressMap, AddressRegion, BlockType, RegionId, RegionKind};

        let mut state = AppState::new();
        state.set_origin(Addr(0x0801));
        state.raw_data = vec![0xEA, 0x60];
        state.block_types = vec![BlockType::Code; 2];
        state.address_map = AddressMap::try_new(
            Addr(0x0801),
            vec![AddressRegion {
                id: RegionId(1),
                file_start: 0,
                file_end: 2,
                kind: RegionKind::Relocated {
                    runtime_origin: Addr(0x0000),
                },
                name: Some("zp_stub".to_string()),
                pre_label: None,
                disallow_inward: false,
                disallow_outward: false,
            }],
            2,
        )
        .expect("valid ZP relocated region");

        for (assembler, expected_start_mnemonic, comment_prefix) in [
            (Assembler::Acme, "!pseudopc", ";"),
            (Assembler::Kick, ".pseudopc", "//"),
        ] {
            state.settings.assembler = assembler;
            state.disassemble();

            let start_line = state
                .disassembly
                .iter()
                .find(|l| l.kind == DisassemblyLineKind::RegionStart(RegionId(1)))
                .expect("RegionStart line must be emitted");
            assert_eq!(start_line.address, Addr::ZERO);
            assert_eq!(start_line.mnemonic, expected_start_mnemonic);
            assert_eq!(start_line.operand, "$0000 {");
            assert!(!start_line.is_enum_definition(comment_prefix));
            assert!(!start_line.is_unindented_scope(comment_prefix));
            assert_eq!(
                start_line.classify_kind(comment_prefix),
                DisassemblyLineKind::RegionStart(RegionId(1))
            );

            let end_line = state
                .disassembly
                .iter()
                .find(|l| l.kind == DisassemblyLineKind::RegionEnd(RegionId(1)))
                .expect("RegionEnd line must be emitted");
            assert_eq!(end_line.mnemonic, "}");
            assert!(!end_line.is_enum_definition(comment_prefix));
            assert!(!end_line.is_unindented_scope(comment_prefix));
            assert_eq!(
                end_line.classify_kind(comment_prefix),
                DisassemblyLineKind::RegionEnd(RegionId(1))
            );
        }
    }

    #[test]
    fn test_mid_instruction_label_and_patch_brk_use_file_offset() {
        use crate::state::{AddressMap, AddressRegion, BlockType, RegionId, RegionKind};

        let mut state = AppState::new();
        state.set_origin(Addr(0x0801));
        // Two 6-byte overlays R1 ([0..6)) and R2 ([6..12)) both mapping runtime $0334..=$0339:
        // offset 0..3: JMP $0337 (4C 37 03), offset 3: NOP (EA), offset 4..6: BRK #$42 (00 42)
        let stub = [0x4C, 0x37, 0x03, 0xEA, 0x00, 0x42];
        state.raw_data = [stub, stub].concat();
        state.block_types = vec![BlockType::Code; 12];
        state.settings.brk_single_byte = false;
        state.settings.patch_brk = true;
        state.address_map = AddressMap::try_new(
            Addr(0x0801),
            vec![
                AddressRegion {
                    id: RegionId(1),
                    file_start: 0,
                    file_end: 6,
                    kind: RegionKind::Relocated {
                        runtime_origin: Addr(0x0334),
                    },
                    name: Some("r1".to_string()),
                    pre_label: None,
                    disallow_inward: false,
                    disallow_outward: false,
                },
                AddressRegion {
                    id: RegionId(2),
                    file_start: 6,
                    file_end: 12,
                    kind: RegionKind::Relocated {
                        runtime_origin: Addr(0x0334),
                    },
                    name: Some("r2".to_string()),
                    pre_label: None,
                    disallow_inward: false,
                    disallow_outward: false,
                },
            ],
            12,
        )
        .expect("valid overlapping regions");

        for (offset, name) in [
            (1, "r1_mid"),
            (5, "r1_brk_arg"),
            (7, "r2_mid"),
            (11, "r2_brk_arg"),
        ] {
            state.labels.insert(
                Location::Offset(offset),
                vec![Label {
                    name: name.to_string(),
                    kind: LabelKind::User,
                    label_type: LabelType::UserDefined,
                }],
            );
        }

        state.disassemble();

        let r1_jmp = state
            .disassembly
            .iter()
            .find(|l| l.file_offset == Some(0))
            .expect("R1 JMP line at offset 0");
        assert_eq!(
            r1_jmp.mid_instruction_labels(&state),
            vec![MidInstructionLabel {
                address: Addr(0x0335),
                name: "r1_mid".to_string(),
                label_type: LabelType::UserDefined,
                offset: 1,
            }]
        );

        let r2_jmp = state
            .disassembly
            .iter()
            .find(|l| l.file_offset == Some(6))
            .expect("R2 JMP line at offset 6");
        assert_eq!(
            r2_jmp.mid_instruction_labels(&state),
            vec![MidInstructionLabel {
                address: Addr(0x0335),
                name: "r2_mid".to_string(),
                label_type: LabelType::UserDefined,
                offset: 1,
            }]
        );

        let r1_brk_arg = state
            .disassembly
            .iter()
            .find(|l| l.file_offset == Some(5))
            .expect("R1 BRK patch byte at offset 5");
        assert_eq!(r1_brk_arg.label.as_deref(), Some("r1_brk_arg"));

        let r2_brk_arg = state
            .disassembly
            .iter()
            .find(|l| l.file_offset == Some(11))
            .expect("R2 BRK patch byte at offset 11");
        assert_eq!(r2_brk_arg.label.as_deref(), Some("r2_brk_arg"));
    }

    #[test]
    fn test_long_pre_label_stays_inline_without_blank_row() {
        let line = DisassemblyLine {
            address: Addr(0x0808),
            bytes: Vec::new(),
            mnemonic: String::new(),
            operand: String::new(),
            comment: "x-ref: $0800".to_string(),
            line_comment: None,
            label: Some("very_long_prelabel_stub_24".to_string()),
            opcode: None,
            show_bytes: false,
            target_address: None,
            external_label_address: None,
            is_collapsed: false,
            kind: DisassemblyLineKind::PreLabel(RegionId(1)),
            file_offset: None,
            region_id: Some(RegionId(1)),
        };

        for assembler in [Assembler::Tass64, Assembler::Ca65] {
            let fmt = Disassembler::formatter(assembler);
            assert_eq!(
                line.label_placement(fmt),
                LabelPlacement::Inline,
                "Long PreLabel must stay Inline for {assembler:?}"
            );
        }
    }

    #[test]
    fn test_mid_instruction_labels_on_64kb_line_uses_range_order() {
        let mut state = AppState::new();
        state
            .load_binary(Addr(0x0000), vec![0xEA; 65_536])
            .expect("load 64 KB binary");
        state.labels.insert(
            Location::Offset(0),
            vec![Label {
                name: "base_lbl".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::UserDefined,
            }],
        );
        state.labels.insert(
            Location::Offset(50_000),
            vec![Label {
                name: "lbl_high".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::UserDefined,
            }],
        );
        state.labels.insert(
            Location::Offset(100),
            vec![Label {
                name: "lbl_low".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::UserDefined,
            }],
        );

        let mut line = make_base_line();
        line.address = Addr(0x0000);
        line.bytes = vec![0xEA; 65_536];
        line.file_offset = Some(0);

        let mids = line.mid_instruction_labels(&state);
        assert_eq!(mids.len(), 2);
        assert_eq!(mids[0].offset, 100);
        assert_eq!(mids[0].address, Addr(100));
        assert_eq!(mids[0].name, "lbl_low");
        assert_eq!(mids[1].offset, 50_000);
        assert_eq!(mids[1].address, Addr(50_000));
        assert_eq!(mids[1].name, "lbl_high");
    }
}
