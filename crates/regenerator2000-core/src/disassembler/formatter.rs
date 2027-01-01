//! Cross-assembler formatting trait, operand context, and shared operand rendering.
//!
//! This module defines [`Formatter`], [`FormatContext`], [`TextFragment`], and [`FileDirective`].
//! It provides the default 6502 operand formatting logic shared across `64tass`, `ACME`, `ca65`,
//! and `KickAssembler`, enforcing context-sensitive [`SymbolicOffset`]
//! parenthesization and zero-page vs. 16-bit width preservation.

use super::context::{self, ResolvedEnumValue};
use super::symbols::{self, ScopeNameMap};
use crate::cpu::{AddressingMode, Opcode};
use crate::state::{
    Addr, AddressMap, AnnotationManager, DocumentSettings, EnumDefinition, ImmediateFormat, Label,
    Location, OffsetAddressing, OffsetParentheses, RegionId, ResolutionTarget, SymbolicOffset,
    SymbolicOffsetBase,
};
use std::borrow::Cow;
use std::collections::BTreeMap;

/// Describes what immediately follows the end of an explicit
/// [`AddressRegion`](crate::state::AddressRegion) during linear disassembly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegionSuccessor {
    /// The region ends at the end of the binary (`pc >= data.len()`).
    EndOfFile,
    /// Implicit Base Space follows immediately after the region.
    BaseSpace,
    /// Another [`RegionKind::Relocated`](crate::state::RegionKind::Relocated) region follows immediately.
    Relocated,
    /// A [`RegionKind::NonAddressable`](crate::state::RegionKind::NonAddressable) region follows immediately.
    NonAddressable,
}

/// A fragment of a PETSCII or screen-code text block.
pub enum TextFragment {
    /// Printable text literal segment.
    Text(String),
    /// Non-printable or non-roundtripping raw byte value.
    Byte(u8),
}

/// A single assembler directive line rendered for region transitions or base-origin re-anchoring.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormattedDirective {
    /// Assembler directive mnemonic (for example, `".org"`, `".reloc"`, or `".pseudopc"`).
    pub mnemonic: String,
    /// Formatted operand string (empty when the directive takes no operand).
    pub operand: String,
}

impl FormattedDirective {
    /// Constructs a [`FormattedDirective`] from `mnemonic` and `operand`.
    #[must_use]
    pub fn new(mnemonic: impl Into<String>, operand: impl Into<String>) -> Self {
        Self {
            mnemonic: mnemonic.into(),
            operand: operand.into(),
        }
    }
}

/// A top-level assembler directive placed after the header banner and before symbol definitions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDirective {
    /// Directive text (for example, `".macpack cbm"`).
    pub directive: String,
    /// Optional side comment that explains the directive (for example, `"adds support for scrcode"`).
    pub comment: Option<String>,
}

/// Read-only instruction context passed to [`Formatter::format_operand`] and [`Formatter::format_instruction`].
pub struct FormatContext<'ctx> {
    /// Decoded 6502 [`Opcode`] metadata.
    pub opcode: &'ctx Opcode,
    /// Raw operand bytes that follow the opcode byte (`0..=2` bytes).
    pub operands: &'ctx [u8],
    /// Memory [`Addr`] of the instruction opcode byte.
    pub address: Addr,
    /// Persistent [`Location`] of the instruction site.
    pub site_location: Location,
    /// Authoritative [`AddressMap`] for resolving operand targets.
    pub address_map: &'ctx AddressMap,
    /// Total length in bytes of the disassembled binary buffer.
    pub data_len: usize,
    /// Optional pre-resolved [`ResolutionTarget`] for the instruction's operand or byte extractor.
    pub resolved_target: Option<ResolutionTarget>,
    /// Location-keyed map of project [`Label`]s.
    pub labels: &'ctx BTreeMap<Location, Vec<Label>>,
    /// Document-level disassembly settings.
    pub settings: &'ctx DocumentSettings,
    /// Sparse per-location annotations.
    pub annotations: &'ctx AnnotationManager,
    /// Optional local label names within the active lexical scope.
    pub local_label_names: Option<&'ctx BTreeMap<Location, String>>,
    /// Optional map from scoped addresses to their enclosing scope names.
    pub label_scope_names: Option<&'ctx ScopeNameMap>,
    /// Name of the lexical scope that encloses [`Self::address`], if any.
    pub current_scope_name: Option<&'ctx str>,
    /// Scoped zero-page variable aliases active in the enclosing lexical scope, if any.
    pub current_scope_vars: Option<&'ctx BTreeMap<Addr, String>>,
    /// Scope resolution separator for the target assembler (for example, `"."` or `"::"`).
    pub scope_separator: &'ctx str,
    /// Optional local label prefix for the target assembler (for example, `"_"`, `"."`, or `"@"`).
    pub local_prefix: Option<&'ctx str>,

    /// Project-local enum definitions keyed by enum name.
    pub enums: &'ctx BTreeMap<String, EnumDefinition>,
    /// User-level global enum definitions keyed by enum name.
    pub user_global_enums: &'ctx BTreeMap<String, EnumDefinition>,
    /// Built-in platform enum definitions keyed by enum name.
    pub builtin_enums: &'ctx BTreeMap<String, EnumDefinition>,
}

impl FormatContext<'_> {
    #[must_use]
    fn target_resolution(&self, target: Addr) -> Cow<'_, ResolutionTarget> {
        self.resolved_target.as_ref().map_or_else(
            || {
                let pinned_space = self
                    .annotations
                    .get(self.site_location)
                    .and_then(|e| e.target_region);
                Cow::Owned(self.address_map.resolve_target(
                    self.site_location.offset(),
                    target,
                    pinned_space,
                    self.data_len,
                ))
            },
            Cow::Borrowed,
        )
    }

    #[must_use]
    fn active_pre_label_offset(&self, region_id: RegionId) -> Option<usize> {
        self.address_map
            .region_by_id(region_id)
            .filter(|_| {
                symbols::resolve_pre_label_name(self.address_map, self.labels, region_id).is_some()
            })
            .map(|r| r.file_start)
    }

    #[must_use]
    fn symbolic_offset_target_offset(&self, sym: SymbolicOffset) -> Option<usize> {
        match sym.base {
            SymbolicOffsetBase::Location(Location::Offset(base_off))
                if !symbols::has_active_address_offset(
                    Location::Offset(base_off),
                    self.labels,
                    self.annotations,
                    self.address_map,
                ) && self.labels.contains_key(&Location::Offset(base_off)) =>
            {
                Some(base_off)
            }
            SymbolicOffsetBase::PreLabel(region_id) => self.active_pre_label_offset(region_id),
            _ => None,
        }
    }

    /// Resolves the formatted symbol or unparenthesized [`SymbolicOffset`]
    /// expression for `address` within the current scope context (for example, `"zp_ptr + 1"`).
    ///
    /// Direct and indexed memory operands must remain **unparenthesized**. Outer parentheses
    /// (such as `lda (zp_ptr + 1)`) turn `ZeroPage` or `Absolute` modes into `Indirect` in `64tass` and `ca65`.
    #[must_use]
    pub fn resolve_label(&self, address: Addr) -> Option<String> {
        let addressing = if self.opcode.mode.is_zero_page() {
            OffsetAddressing::ZeroPage
        } else {
            OffsetAddressing::Absolute
        };
        symbols::resolve_target_symbol(
            self.site_location,
            None,
            &self.target_resolution(address),
            address,
            addressing,
            self.address_map,
            self.labels,
            self.settings,
            self.annotations,
            self.local_label_names,
            self.label_scope_names,
            self.current_scope_name,
            self.current_scope_vars,
            self.scope_separator,
            self.local_prefix,
            OffsetParentheses::Bare,
            |base| {
                // ACME treats any 4-digit hex literal for a zero-page value (`$00fb + 1`) as an
                // explicit force-absolute override, expanding a 2-byte `ZeroPage` opcode (`A5 FC`)
                // into a 3-byte `Absolute` opcode (`AD FC 00`). Format unlabelled zero-page bases
                // as 2-digit `$fb + 1` in 2-byte zero-page modes, and 4-digit `$00fb + 1` in 16-bit modes.
                if addressing.is_zero_page() && base.0 <= 0xFF {
                    format!("${base:02x}")
                } else {
                    format!("${base:04x}")
                }
            },
        )
        .label
    }

    /// Resolves the operand expression for `#<` and `#>` unary byte-extractor immediates,
    /// parenthesizing any non-zero [`SymbolicOffset`] displacement
    /// (for example, `"#<(sub_C100 - 1)"` and `"#>(sub_C100 - 1)"`).
    ///
    /// In `64tass`, `ca65`, and `KickAssembler`, unary `<` and `>` bind tighter than binary `+`
    /// and `-`. Without parentheses, `#>sub_C105 - 1` evaluates `(>$C105) - 1 = $C0` instead of
    /// `>($C104) = $C1`.
    #[must_use]
    pub fn resolve_byte_operator_label(&self, target: Addr) -> String {
        let format_hex = |addr: Addr| {
            if addr.0 <= 0xFF {
                format!("${addr:02x}")
            } else {
                format!("${addr:04x}")
            }
        };
        symbols::resolve_target_symbol(
            self.site_location,
            None,
            &self.target_resolution(target),
            target,
            OffsetAddressing::Absolute,
            self.address_map,
            self.labels,
            self.settings,
            self.annotations,
            self.local_label_names,
            self.label_scope_names,
            self.current_scope_name,
            self.current_scope_vars,
            self.scope_separator,
            self.local_prefix,
            OffsetParentheses::Parenthesized,
            format_hex,
        )
        .label
        .unwrap_or_else(|| format_hex(target))
    }

    /// Returns the target byte offset in `raw_data` when a zero-page instruction resolves to an
    /// internal symbolic label (direct label, [`SymbolicOffset`], or region `PreLabel`).
    #[must_use]
    pub fn zero_page_symbolic_target_offset(&self) -> Option<usize> {
        if !self.opcode.mode.is_zero_page() || self.operands.is_empty() {
            return None;
        }
        let zp_addr = Addr::from(u16::from(self.operands[0]));

        // Scoped ZP variable equates are emitted at the top of the enclosing scope (before
        // any instruction in the scope), so they are never forward references unless overridden
        // by a Tier 1 per-site symbolic offset pointing to a later internal label.
        if self
            .current_scope_vars
            .is_some_and(|vars| vars.contains_key(&zp_addr))
        {
            return symbols::resolve_tier1_symbolic_offset_for_mode(
                self.site_location,
                zp_addr,
                OffsetAddressing::ZeroPage,
                self.annotations,
                self.address_map,
            )
            .and_then(|sym| self.symbolic_offset_target_offset(sym));
        }

        match &*self.target_resolution(zp_addr) {
            &ResolutionTarget::Location(Location::PreLabel(region_id)) => {
                if let Some(sym) = symbols::resolve_tier1_symbolic_offset_for_mode(
                    self.site_location,
                    zp_addr,
                    OffsetAddressing::ZeroPage,
                    self.annotations,
                    self.address_map,
                ) {
                    self.symbolic_offset_target_offset(sym)
                } else {
                    self.active_pre_label_offset(region_id)
                }
            }
            &ResolutionTarget::Location(eff_loc) => {
                if let Some(sym) = symbols::resolve_effective_symbolic_offset_for_mode(
                    self.site_location,
                    eff_loc,
                    zp_addr,
                    OffsetAddressing::ZeroPage,
                    self.labels,
                    self.annotations,
                    self.address_map,
                ) {
                    self.symbolic_offset_target_offset(sym)
                } else if let Location::Offset(off) = eff_loc
                    && self.labels.contains_key(&eff_loc)
                    && !symbols::has_active_address_offset(
                        eff_loc,
                        self.labels,
                        self.annotations,
                        self.address_map,
                    )
                {
                    Some(off)
                } else {
                    None
                }
            }
            ResolutionTarget::Ambiguous(_) => symbols::resolve_tier1_symbolic_offset_for_mode(
                self.site_location,
                zp_addr,
                OffsetAddressing::ZeroPage,
                self.annotations,
                self.address_map,
            )
            .and_then(|sym| self.symbolic_offset_target_offset(sym)),
        }
    }

    /// Returns `true` when a zero-page instruction references a symbolic label defined later in
    /// the binary (`target_offset > site_offset`), requiring explicit zero-page forcing in
    /// single-pass/forward-sensitive assemblers (`ACME`, `KickAssembler`, `ca65`).
    #[must_use]
    pub fn needs_forward_zero_page_force(&self) -> bool {
        let Some(site_off) = self.site_location.offset() else {
            return false;
        };
        self.zero_page_symbolic_target_offset()
            .is_some_and(|off| off > site_off)
    }

    /// Returns `true` when a zero-page instruction references an internal symbolic label.
    ///
    /// Used by `ACME`, where any forward reference or byte-extraction (`<zp_lbl`) earlier in the
    /// file taints the symbol's pass-1 addressing flag as 16-bit and causes even backward
    /// `lda zp_lbl` references to emit 3-byte absolute opcodes unless `+1` is specified.
    #[must_use]
    pub fn targets_internal_zero_page_symbol(&self) -> bool {
        self.zero_page_symbolic_target_offset().is_some()
    }

    /// Resolves `value` against the enum annotation at [`Self::site_location`], if any.
    #[must_use]
    pub fn resolve_enum_value(&self, value: u16) -> Option<ResolvedEnumValue> {
        context::resolve_enum_at(
            self.annotations,
            self.enums,
            self.user_global_enums,
            self.builtin_enums,
            self.site_location,
            value,
        )
    }

    /// Returns `true` when `preserve_long_bytes` is active and an `Absolute*` operand fits in `$00..=$FF`.
    #[must_use]
    pub fn should_force_absolute(&self) -> bool {
        self.settings.preserve_long_bytes
            && matches!(
                self.opcode.mode,
                AddressingMode::Absolute | AddressingMode::AbsoluteX | AddressingMode::AbsoluteY
            )
            && self
                .operands
                .get(..2)
                .is_some_and(|ops| (u16::from(ops[1]) << 8 | u16::from(ops[0])) <= 0xFF)
    }
}

/// Target-specific syntax formatter for a 6502 cross-assembler dialect.
pub trait Formatter {
    /// Returns the human-readable name of the target assembler.
    fn name(&self) -> &'static str;

    /// Returns the official homepage URL of the target assembler.
    fn homepage_url(&self) -> &'static str;

    /// Returns the line-comment prefix string (`";"` or `"//"`).
    fn comment_prefix(&self) -> &'static str;

    /// Returns the directive mnemonic for raw 8-bit byte data (for example, `".byte"` or `"!byte"`).
    fn byte_directive(&self) -> &'static str;

    /// Returns the directive mnemonic for 16-bit word data (for example, `".word"` or `"!word"`).
    fn word_directive(&self) -> &'static str;

    /// Returns the directive mnemonic for repeated byte runs (for example, `".fill"` or `".res"`).
    fn fill_directive(&self) -> &'static str;

    /// Formats a single 8-bit `byte` literal in hexadecimal.
    fn format_byte(&self, byte: u8) -> String;

    /// Formats a 16-bit memory `address` literal in hexadecimal.
    fn format_address(&self, address: Addr) -> String;

    /// Returns the operand string for [`AddressingMode::Accumulator`] (`"a"` or `""`).
    fn accumulator_operand(&self) -> &'static str {
        ""
    }

    /// Returns an operand prefix (such as `"@w "` in `64tass`) when a 16-bit absolute instruction
    /// targets a zero-page address (`$0000..=$00FF`) and `preserve_long_bytes` is enabled.
    fn absolute_zero_page_prefix(&self) -> Option<&'static str> {
        None
    }

    /// Formats the operand string for the instruction in `ctx`.
    fn format_operand(&self, ctx: &FormatContext) -> String {
        let immediate_format = ctx
            .annotations
            .get(ctx.site_location)
            .and_then(|e| e.immediate_format);

        match ctx.opcode.mode {
            AddressingMode::Implied => String::new(),
            AddressingMode::Accumulator => self.accumulator_operand().to_string(),
            AddressingMode::Immediate => {
                let val = ctx.operands[0];
                if let Some(resolved) = ctx.resolve_enum_value(u16::from(val)) {
                    return format!(
                        "#{}",
                        self.format_enum_reference(&resolved.enum_name, &resolved.variant_name)
                    );
                }
                match immediate_format {
                    Some(ImmediateFormat::InvertedHex) => format!("#~${:02x}", !val),
                    Some(ImmediateFormat::Decimal) => format!("#{val}"),
                    Some(ImmediateFormat::NegativeDecimal) => format!("#{}", val as i8),
                    Some(ImmediateFormat::Binary) => format!("#%{val:08b}"),
                    Some(ImmediateFormat::InvertedBinary) => format!("#~%{:08b}", !val),
                    Some(ImmediateFormat::LowByte(target)) => {
                        format!("#<{}", ctx.resolve_byte_operator_label(target))
                    }
                    Some(ImmediateFormat::HighByte(target)) => {
                        format!("#>{}", ctx.resolve_byte_operator_label(target))
                    }
                    _ => format!("#${val:02x}"),
                }
            }
            AddressingMode::ZeroPage => {
                let addr = Addr::from(u16::from(ctx.operands[0]));
                ctx.resolve_label(addr)
                    .unwrap_or_else(|| format!("${addr:02x}"))
            }
            AddressingMode::ZeroPageX => {
                let addr = Addr::from(u16::from(ctx.operands[0]));
                ctx.resolve_label(addr)
                    .map_or_else(|| format!("${addr:02x},x"), |name| format!("{name},x"))
            }
            AddressingMode::ZeroPageY => {
                let addr = Addr::from(u16::from(ctx.operands[0]));
                ctx.resolve_label(addr)
                    .map_or_else(|| format!("${addr:02x},y"), |name| format!("{name},y"))
            }
            AddressingMode::Relative => {
                let offset = ctx.operands[0] as i8;
                let target = ctx.address.wrapping_add(2).wrapping_add(offset as u16);
                ctx.resolve_label(target)
                    .unwrap_or_else(|| format!("${target:04x}"))
            }
            AddressingMode::Absolute | AddressingMode::AbsoluteX | AddressingMode::AbsoluteY => {
                let addr = Addr(u16::from(ctx.operands[1]) << 8 | u16::from(ctx.operands[0]));
                let suffix = match ctx.opcode.mode {
                    AddressingMode::AbsoluteX => ",x",
                    AddressingMode::AbsoluteY => ",y",
                    _ => "",
                };
                let base = ctx.resolve_label(addr).map_or_else(
                    || format!("${addr:04x}{suffix}"),
                    |name| format!("{name}{suffix}"),
                );
                if ctx.should_force_absolute()
                    && let Some(prefix) = self.absolute_zero_page_prefix()
                {
                    format!("{prefix}{base}")
                } else {
                    base
                }
            }
            AddressingMode::Indirect => {
                let addr = Addr(u16::from(ctx.operands[1]) << 8 | u16::from(ctx.operands[0]));
                ctx.resolve_label(addr)
                    .map_or_else(|| format!("(${addr:04x})"), |name| format!("({name})"))
            }
            AddressingMode::IndirectX => {
                let addr = Addr::from(u16::from(ctx.operands[0]));
                ctx.resolve_label(addr)
                    .map_or_else(|| format!("(${addr:02x},x)"), |name| format!("({name},x)"))
            }
            AddressingMode::IndirectY => {
                let addr = Addr::from(u16::from(ctx.operands[0]));
                ctx.resolve_label(addr)
                    .map_or_else(|| format!("(${addr:02x}),y"), |name| format!("({name}),y"))
            }
            AddressingMode::Unknown => "???".to_string(),
        }
    }

    /// Formats the target-specific syntax for a full enum definition block.
    fn format_enum_definition(&self, enum_def: &EnumDefinition) -> String;

    /// Formats a scoped enum variant reference for operand and data contexts.
    fn format_enum_reference(&self, enum_name: &str, variant_name: &str) -> String;

    /// Formats an instruction mnemonic (typically lowercase).
    fn format_mnemonic(&self, mnemonic: &str) -> String;

    /// Formats a symbol name for operand reference or internal storage.
    fn format_label(&self, name: &str) -> String;

    /// Formats a symbol name at its definition site (for example, appending `":"` in `ca65`).
    fn format_label_definition(&self, name: &str) -> String;

    /// Returns the prefix for user-defined local labels, if the assembler uses one.
    fn local_label_prefix(&self) -> Option<&'static str> {
        None
    }

    /// Returns the separator between a scope name and an inner label name.
    fn scope_resolution_separator(&self) -> &'static str {
        "."
    }

    /// Formats PETSCII [`TextFragment`]s into `(directive, operand, has_bytes)` rows.
    fn format_text(
        &self,
        fragments: &[TextFragment],
        is_start: bool,
        is_end: bool,
    ) -> Vec<(String, String, bool)>;

    /// Returns setup directives to place before a screen-code text block.
    fn format_screencode_pre(&self) -> Vec<(String, String)>;

    /// Formats screen-code [`TextFragment`]s into `(directive, operand, has_bytes)` rows.
    fn format_screencode(&self, fragments: &[TextFragment]) -> Vec<(String, String, bool)>;

    /// Returns closing directives to place after a screen-code text block.
    fn format_screencode_post(&self) -> Vec<(String, String)>;

    /// Returns the screen-code byte value threshold at or above which bytes emit as raw `.byte` values.
    ///
    /// Each assembler's screen-code directive (`!scr`, `scrcode`, or `.text` with screen encoding)
    /// supports a different character range. The default is `0x5f` (screen codes `$00..=$5E` emit
    /// as text and `$5F+` emit as raw bytes), which matches `64tass` and `ACME`.
    fn screencode_byte_threshold(&self) -> u8 {
        0x5f
    }

    /// Formats the program origin directive (for example, `"* = $1000"` or `".org $1000"`).
    fn format_header_origin(&self, origin: Addr) -> String;

    /// Formats the commented build-command header for exported `.asm` files.
    fn format_file_header(&self, file_name: &str, use_illegal_opcodes: bool) -> String {
        let _ = file_name;
        let _ = use_illegal_opcodes;
        String::new()
    }

    /// Returns top-level assembler setup directives to place after the file header banner.
    fn format_file_directives(&self) -> Vec<FileDirective> {
        Vec::new()
    }

    /// Formats an external symbol equate definition (`name = $xxxx`).
    fn format_definition(&self, name: &str, value: u16, is_zp: bool) -> String;

    /// Formats a mid-instruction relative label definition (`name = * + offset`).
    fn format_relative_label(&self, name: &str, offset: usize) -> String {
        format!("{} =*+${offset:02x}", self.format_label(name))
    }

    /// Formats an auto-generated local symbol name (for example, `"l00"`).
    fn format_local_label(&self, index: usize) -> Option<String> {
        Some(format!("l{index:02}"))
    }

    /// Formats the opening line of a lexical scope as `(label, mnemonic, operand)` when supported.
    fn format_scope_start(
        &self,
        _name: Option<&str>,
    ) -> Option<(Option<String>, String, Option<String>)> {
        None
    }

    /// Formats the opening line of a lexical scope at `address` (optionally inside `region_id`)
    /// as `(label, mnemonic, operand)` when supported.
    ///
    /// Defaults to [`Self::format_scope_start`].
    fn format_scope_start_at(
        &self,
        name: Option<&str>,
        _address: Addr,
        _region_id: Option<RegionId>,
    ) -> Option<(Option<String>, String, Option<String>)> {
        self.format_scope_start(name)
    }

    /// Formats the closing directive of a lexical scope (for example, `".bend"` or `".endproc"`).
    fn format_scope_end(&self) -> Option<String> {
        None
    }

    /// Returns `true` if the target assembler supports lexical scope blocks.
    fn supports_scopes(&self) -> bool {
        false
    }

    /// Formats an external binary file include directive as `(directive, quoted_filename)`.
    fn format_binary_include(&self, filename: &str) -> (String, String) {
        (".binary".to_string(), format!("\"{filename}\""))
    }

    /// Formats the opening pseudo-PC directive(s) for a [`RegionKind::Relocated`](crate::state::RegionKind::Relocated)
    /// region at `runtime_origin`.
    #[must_use]
    fn format_region_start(&self, _runtime_origin: Addr) -> Vec<FormattedDirective> {
        Vec::new()
    }

    /// Formats the closing pseudo-PC directive(s) at the end of a
    /// [`RegionKind::Relocated`](crate::state::RegionKind::Relocated) region given `resume_physical_addr`
    /// and `successor`.
    #[must_use]
    fn format_region_end(
        &self,
        _resume_physical_addr: Addr,
        _successor: RegionSuccessor,
    ) -> Vec<FormattedDirective> {
        Vec::new()
    }

    /// Formats an optional origin re-anchoring directive when Base Space resumes after a
    /// [`RegionKind::NonAddressable`](crate::state::RegionKind::NonAddressable) region following
    /// a `.reloc` exit (used by `ca65`).
    #[must_use]
    fn format_resume_base_origin(&self, _physical_addr: Addr) -> Option<FormattedDirective> {
        None
    }

    /// Formats the `(mnemonic, operand)` pair for a decoded instruction.
    fn format_instruction(&self, ctx: &FormatContext) -> (String, String) {
        (
            self.format_mnemonic(ctx.opcode.mnemonic),
            self.format_operand(ctx),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cpu;
    use crate::disassembler::Disassembler;
    use crate::state::{
        AddressRegion, Assembler, LabelKind, LabelType, OffsetRadix, RegionId, RegionKind,
        SymbolicOffset,
    };

    #[test]
    fn test_forward_zero_page_forcing_all_4_formatters() {
        let opcodes = cpu::opcodes();
        // Forward target `zp_lbl` sits inside relocated ZP region [0x20..0x24) at runtime $0050.
        let data_len = 0x24usize;
        let address_map = AddressMap::try_new(
            Addr(0x0801),
            vec![AddressRegion {
                id: RegionId(1),
                file_start: 0x20,
                file_end: 0x24,
                kind: RegionKind::Relocated {
                    runtime_origin: Addr(0x0050),
                },
                name: Some("zp_vars".to_string()),
                pre_label: Some("zp_src".to_string()),
                disallow_inward: false,
                disallow_outward: false,
            }],
            data_len,
        )
        .expect("valid ZP region");

        let mut labels = BTreeMap::new();
        labels.insert(
            Location::Offset(0x20),
            vec![Label {
                name: "zp_lbl".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::UserDefined,
            }],
        );
        let annotations = AnnotationManager::default();
        let settings = DocumentSettings::default();
        let empty_enums = BTreeMap::new();

        // Forward reference from Base Space offset 0x0000 ($0801) across all 5 ZP modes:
        let mode_cases: &[(u8, &[u8], &str, &str)] = &[
            (0xA5, &[0x50], "lda", "zp_lbl"),     // ZeroPage
            (0xB5, &[0x50], "lda", "zp_lbl,x"),   // ZeroPageX
            (0xB6, &[0x50], "ldx", "zp_lbl,y"),   // ZeroPageY
            (0xA1, &[0x50], "lda", "(zp_lbl,x)"), // IndirectX
            (0xB1, &[0x50], "lda", "(zp_lbl),y"), // IndirectY
        ];

        for &(opcode_byte, operands, expected_mnem, expected_op) in mode_cases {
            let opcode = opcodes[opcode_byte as usize]
                .as_ref()
                .expect("valid ZP opcode");

            for assembler in Assembler::all() {
                let fmt = Disassembler::formatter(*assembler);
                let ctx = FormatContext {
                    opcode,
                    operands,
                    address: Addr(0x0801),
                    site_location: Location::Offset(0x0000),
                    address_map: &address_map,
                    data_len,
                    resolved_target: None,
                    labels: &labels,
                    settings: &settings,
                    annotations: &annotations,
                    local_label_names: None,
                    label_scope_names: None,
                    current_scope_name: None,
                    current_scope_vars: None,
                    scope_separator: fmt.scope_resolution_separator(),
                    local_prefix: fmt.local_label_prefix(),
                    enums: &empty_enums,
                    user_global_enums: &empty_enums,
                    builtin_enums: &empty_enums,
                };
                assert!(
                    ctx.needs_forward_zero_page_force(),
                    "forward ZP reference ({expected_mnem} {expected_op}, {assembler:?}) must require zero-page force"
                );
                let (mnem, op) = fmt.format_instruction(&ctx);

                match assembler {
                    Assembler::Tass64 => {
                        assert_eq!(mnem, expected_mnem, "64tass forward ZP mnemonic");
                        assert_eq!(op, expected_op, "64tass forward ZP operand");
                    }
                    Assembler::Acme => {
                        assert_eq!(
                            mnem,
                            format!("{expected_mnem}+1"),
                            "ACME forward ZP mnemonic"
                        );
                        assert_eq!(op, expected_op, "ACME forward ZP operand");
                    }
                    Assembler::Kick => {
                        if opcode.mode == AddressingMode::IndirectY {
                            assert_eq!(
                                mnem, expected_mnem,
                                "KickAssembler IndirectY must not emit .zp"
                            );
                        } else {
                            assert_eq!(
                                mnem,
                                format!("{expected_mnem}.zp"),
                                "KickAssembler forward ZP mnemonic"
                            );
                        }
                        assert_eq!(op, expected_op, "KickAssembler forward ZP operand");
                    }
                    Assembler::Ca65 => {
                        assert_eq!(mnem, expected_mnem, "ca65 forward ZP mnemonic");
                        if matches!(
                            opcode.mode,
                            AddressingMode::ZeroPage
                                | AddressingMode::ZeroPageX
                                | AddressingMode::ZeroPageY
                        ) {
                            assert_eq!(
                                op,
                                format!("z:{expected_op}"),
                                "ca65 direct/indexed forward ZP operand"
                            );
                        } else {
                            assert_eq!(op, expected_op, "ca65 indirect forward ZP operand");
                        }
                    }
                }
            }
        }

        // Backward reference (site_offset 0x22 > target_offset 0x20) must NOT emit forward-forcing
        // prefix/suffix (except ACME, which always emits `+1` on internal ZP symbol references).
        let lda_zp = opcodes[0xA5].as_ref().expect("LDA zp");
        for assembler in Assembler::all() {
            let fmt = Disassembler::formatter(*assembler);
            let ctx = FormatContext {
                opcode: lda_zp,
                operands: &[0x50],
                address: Addr(0x0052),
                site_location: Location::Offset(0x22),
                address_map: &address_map,
                data_len,
                resolved_target: None,
                labels: &labels,
                settings: &settings,
                annotations: &annotations,
                local_label_names: None,
                label_scope_names: None,
                current_scope_name: None,
                current_scope_vars: None,
                scope_separator: fmt.scope_resolution_separator(),
                local_prefix: fmt.local_label_prefix(),
                enums: &empty_enums,
                user_global_enums: &empty_enums,
                builtin_enums: &empty_enums,
            };
            assert!(
                !ctx.needs_forward_zero_page_force(),
                "backward ZP reference for {assembler:?} must not require forward zero-page force"
            );
            let (mnem, op) = fmt.format_instruction(&ctx);
            // ACME always forces `+1` on internal ZP symbol refs because any forward ref or `<lbl`
            // anywhere in the file taints the symbol's pass-1 addressing width in ACME.
            let expected_mnem = if *assembler == Assembler::Acme {
                "lda+1"
            } else {
                "lda"
            };
            assert_eq!(mnem, expected_mnem, "{assembler:?} backward ZP mnemonic");
            assert_eq!(op, "zp_lbl", "{assembler:?} backward ZP operand");
        }

        // Forward ZP SymbolicOffset (`zp_lbl + 1` targeting $0051) also triggers forward ZP forcing.
        let mut sym_annotations = AnnotationManager::default();
        sym_annotations.update(Location::Offset(0x0000), |e| {
            e.operand_offset = Some(SymbolicOffset {
                base: SymbolicOffsetBase::Location(Location::Offset(0x20)),
                offset: 1,
                radix: OffsetRadix::Decimal,
            });
        });
        let ca65_fmt = Disassembler::formatter(Assembler::Ca65);
        let sym_ctx = FormatContext {
            opcode: lda_zp,
            operands: &[0x51],
            address: Addr(0x0801),
            site_location: Location::Offset(0x0000),
            address_map: &address_map,
            data_len,
            resolved_target: None,
            labels: &labels,
            settings: &settings,
            annotations: &sym_annotations,
            local_label_names: None,
            label_scope_names: None,
            current_scope_name: None,
            current_scope_vars: None,
            scope_separator: ca65_fmt.scope_resolution_separator(),
            local_prefix: ca65_fmt.local_label_prefix(),
            enums: &empty_enums,
            user_global_enums: &empty_enums,
            builtin_enums: &empty_enums,
        };
        assert!(sym_ctx.needs_forward_zero_page_force());
        assert_eq!(
            ca65_fmt.format_instruction(&sym_ctx),
            ("lda".to_string(), "z:zp_lbl + 1".to_string())
        );
    }
}
