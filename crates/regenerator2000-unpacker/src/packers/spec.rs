//! Declarative packer specification types, address sources, and emulation hook facades.
//!
//! This module defines the data-driven model for 6502 binary packers:
//!
//! - [`Pat`] and the [`sig!`](crate::sig) macro define byte patterns with wildcards,
//!   bitmasks, and value sets.
//! - [`Anchor`] and [`Signature`] define where and how signatures match in a
//!   [`LoadedImage`].
//! - [`AddrSource`], [`PointerGuard`], and [`Hints`] define static and runtime address
//!   overrides (depacker address, output range start/end, entry point, forced entry,
//!   and exact-return rules).
//! - [`PatchAddr`] and [`MemoryPatch`] define pre-emulation RAM patches.
//! - [`PackerSpec`] combines signatures, hints, patches, an optional `resolve` function,
//!   an optional `hooks` factory, and a self-test `fixture`.
//! - [`PackerHooks`], [`StepFilter`], [`StepContext`], [`RefineContext`], and [`Bounds`] provide an
//!   emulation-time hook interface that hides CPU and bus internals.
//! - [`system_matches`] gates specs by [`TargetMachine`], and [`PackerSpec::detect`] requires
//!   all `signatures` to match before invoking `resolve`.

use std::fmt::{self, Debug};
use std::ops::RangeInclusive;

use mos6502::cpu::CPU;
use mos6502::instruction::Nmos6502;

use crate::bus::UnpackerMemory;
use crate::machine::Phase;
use crate::system::TargetMachine;

/// Stable identifier for a registered [`PackerSpec`] (for example, `"eagle"` or `"exomizer.v3"`).
pub type PackerId = &'static str;

/// Returns `true` if `id` is a valid, canonical [`PackerId`].
///
/// A valid identifier is not empty and starts with an ASCII lowercase letter or digit.
/// It contains only ASCII lowercase alphanumeric characters, `'_'`, `'.'`, or `'-'`,
/// with no consecutive or trailing separators.
///
/// # Examples
///
/// ```
/// use regenerator2000_unpacker::packers::spec::is_valid_packer_id;
///
/// assert!(is_valid_packer_id("eagle"));
/// assert!(is_valid_packer_id("exomizer.v3"));
/// assert!(is_valid_packer_id("1001_card_cruncher.acm"));
/// assert!(!is_valid_packer_id(""));
/// assert!(!is_valid_packer_id("Eagle"));
/// assert!(!is_valid_packer_id("bad id"));
/// ```
#[must_use]
pub fn is_valid_packer_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    let Some((&first, rest)) = bytes.split_first() else {
        return false;
    };
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return false;
    }
    let mut prev_sep = false;
    for &b in rest {
        if b.is_ascii_lowercase() || b.is_ascii_digit() {
            prev_sep = false;
        } else if matches!(b, b'_' | b'.' | b'-') {
            if prev_sep {
                return false;
            }
            prev_sep = true;
        } else {
            return false;
        }
    }
    !prev_sep
}

// ===========================================================================
// Signature patterns (`Pat`, `sig!`, `Anchor`, `Signature`)
// ===========================================================================

/// One element of a [`Signature`] byte pattern.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pat {
    /// Matches only the exact byte value.
    Byte(u8),
    /// Matches any byte value (`0x00..=0xFF`).
    Any,
    /// Matches when `(byte & mask) == eq` (for example, TBC `& 0xFD == 0x84`).
    Mask {
        /// Bitmask applied to the candidate byte before comparison.
        mask: u8,
        /// Expected value after the bitmask.
        eq: u8,
    },
    /// Matches when `byte` equals any element in the slice (for example, Exomizer `0x34 | 0x50`).
    OneOf(&'static [u8]),
}

impl Pat {
    /// Returns `true` if `byte` matches this pattern element.
    ///
    /// # Examples
    ///
    /// ```
    /// use regenerator2000_unpacker::packers::spec::Pat;
    ///
    /// assert!(Pat::Byte(0x78).matches(0x78));
    /// assert!(!Pat::Byte(0x78).matches(0x79));
    /// assert!(Pat::Any.matches(0x00));
    /// assert!(Pat::Mask { mask: 0xFD, eq: 0x84 }.matches(0x86));
    /// assert!(Pat::OneOf(&[0x34, 0x50]).matches(0x50));
    /// assert!(!Pat::OneOf(&[]).matches(0x00));
    /// ```
    #[must_use]
    pub fn matches(self, byte: u8) -> bool {
        match self {
            Self::Byte(expected) => byte == expected,
            Self::Any => true,
            Self::Mask { mask, eq } => (byte & mask) == eq,
            Self::OneOf(choices) => choices.contains(&byte),
        }
    }
}

/// Builds a `&'static [Pat]` slice from byte literals, wildcards (`_` or `__`),
/// `OneOf` slices (`[a, b]`), and `Mask` pairs (`(mask, eq)`).
///
/// Separate tokens with spaces or commas.
///
/// # Examples
///
/// ```
/// use regenerator2000_unpacker::packers::spec::Pat;
/// use regenerator2000_unpacker::sig;
///
/// const S: &[Pat] = sig![0x78, 0xA2, __, [0x34, 0x50], (0xFD, 0x84)];
/// assert_eq!(
///     S,
///     &[
///         Pat::Byte(0x78),
///         Pat::Byte(0xA2),
///         Pat::Any,
///         Pat::OneOf(&[0x34, 0x50]),
///         Pat::Mask { mask: 0xFD, eq: 0x84 },
///     ]
/// );
/// ```
#[macro_export]
macro_rules! sig {
    (@munch [ $($acc:tt)* ]) => {
        &[ $($acc)* ]
    };
    (@munch [ $($acc:tt)* ] , $($rest:tt)*) => {
        $crate::sig!(@munch [ $($acc)* ] $($rest)*)
    };
    (@munch [ $($acc:tt)* ] _ $($rest:tt)*) => {
        $crate::sig!(@munch [ $($acc)* $crate::packers::spec::Pat::Any, ] $($rest)*)
    };
    (@munch [ $($acc:tt)* ] __ $($rest:tt)*) => {
        $crate::sig!(@munch [ $($acc)* $crate::packers::spec::Pat::Any, ] $($rest)*)
    };
    (@munch [ $($acc:tt)* ] [ $($choice:expr),* $(,)? ] $($rest:tt)*) => {
        $crate::sig!(@munch [ $($acc)* $crate::packers::spec::Pat::OneOf(&[ $($choice),* ]), ] $($rest)*)
    };
    (@munch [ $($acc:tt)* ] ( $mask:expr , $eq:expr ) $($rest:tt)*) => {
        $crate::sig!(@munch [ $($acc)* $crate::packers::spec::Pat::Mask { mask: $mask, eq: $eq }, ] $($rest)*)
    };
    (@munch [ $($acc:tt)* ] $byte:literal $($rest:tt)*) => {
        $crate::sig!(@munch [ $($acc)* $crate::packers::spec::Pat::Byte($byte), ] $($rest)*)
    };
    ($($tokens:tt)*) => {
        $crate::sig!(@munch [] $($tokens)*)
    };
}

pub use crate::sig;

/// Search location for a [`Signature`] in a [`LoadedImage`].
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Anchor {
    /// Non-negative offset from [`TargetMachine::default_basic_start`] (for example, `$0801 + offset` on C64).
    BasicStart {
        /// Unsigned byte offset added to `system.default_basic_start()`.
        offset: u16,
    },
    /// Fixed absolute 16-bit memory address.
    Absolute(u16),
    /// Inclusive absolute address range searched in ascending order (for example, `0x0810..=0x0840`).
    Window(RangeInclusive<u16>),
    /// Forward (ascending) scan across `load_addr..=load_addr + max_offset` (inclusive),
    /// clamped by `image.effective_load_end() - pattern_len` and `$FFFF`.
    ScanFromLoad {
        /// Maximum offset past `load_addr` to test as a signature start position.
        max_offset: usize,
    },
    /// Backward (descending) scan from `image.effective_load_end() - pattern.len()` down by at most
    /// `max_offset` bytes, bounded below by `image.load_addr`.
    ScanBackFromEnd {
        /// Maximum backward distance from the highest valid start position.
        max_offset: usize,
    },
    /// Ordered list of candidate anchors tested in sequence.
    Candidates(&'static [Self]),
}

impl Anchor {
    /// Calls `predicate` on each candidate start address for a pattern of length `pattern_len`
    /// in `image` in probe order. Returns `Some(R)` on the first match.
    ///
    /// Performs zero heap allocations.
    #[must_use]
    pub fn find_position<R, F>(
        &self,
        image: &LoadedImage<'_>,
        pattern_len: usize,
        mut predicate: F,
    ) -> Option<R>
    where
        F: FnMut(u16) -> Option<R>,
    {
        self.find_position_ref(image, pattern_len, &mut predicate)
    }

    fn find_position_ref<R, F>(
        &self,
        image: &LoadedImage<'_>,
        pattern_len: usize,
        predicate: &mut F,
    ) -> Option<R>
    where
        F: FnMut(u16) -> Option<R>,
    {
        match self {
            Self::BasicStart { offset } => {
                let addr = image.system.default_basic_start().checked_add(*offset)?;
                predicate(addr)
            }
            Self::Absolute(addr) => predicate(*addr),
            Self::Window(range) => {
                let start = *range.start();
                let end = *range.end();
                if start <= end {
                    for addr in start..=end {
                        if let Some(res) = predicate(addr) {
                            return Some(res);
                        }
                    }
                }
                None
            }
            Self::ScanFromLoad { max_offset } => {
                let start = usize::from(image.load_addr);
                let limit_from_offset = start.saturating_add(*max_offset);
                let limit_from_end = image.effective_load_end().saturating_sub(pattern_len);
                let upper = limit_from_offset
                    .min(limit_from_end)
                    .min(usize::from(u16::MAX));
                if start <= upper {
                    for p in start..=upper {
                        if let Ok(addr) = u16::try_from(p)
                            && let Some(res) = predicate(addr)
                        {
                            return Some(res);
                        }
                    }
                }
                None
            }
            Self::ScanBackFromEnd { max_offset } => {
                let end_bound = image.effective_load_end();
                if end_bound < pattern_len {
                    return None;
                }
                let upper = (end_bound - pattern_len).min(usize::from(u16::MAX));
                let lower = usize::from(image.load_addr).max(upper.saturating_sub(*max_offset));
                if lower <= upper {
                    for p in (lower..=upper).rev() {
                        if let Ok(addr) = u16::try_from(p)
                            && let Some(res) = predicate(addr)
                        {
                            return Some(res);
                        }
                    }
                }
                None
            }
            Self::Candidates(anchors) => {
                for anchor in *anchors {
                    if let Some(res) = anchor.find_position_ref(image, pattern_len, predicate) {
                        return Some(res);
                    }
                }
                None
            }
        }
    }
}

/// A byte pattern anchored by an [`Anchor`].
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signature {
    /// Search location for `pattern` in memory.
    pub anchor: Anchor,
    /// Contiguous sequence of byte patterns that must match at the anchor position.
    pub pattern: &'static [Pat],
}

impl Signature {
    /// Returns `true` if `self.pattern` matches `mem` at `addr`.
    ///
    /// Returns `false` if `addr + self.pattern.len()` exceeds `mem.len()` or `0x1_0000`.
    #[must_use]
    pub fn matches_at(&self, mem: &[u8], addr: u16) -> bool {
        let start = usize::from(addr);
        let Some(end) = start.checked_add(self.pattern.len()) else {
            return false;
        };
        // Reject patterns that cross the 64 KB address boundary ($FFFF -> $10000).
        if end > 0x1_0000 {
            return false;
        }
        let Some(slice) = mem.get(start..end) else {
            return false;
        };
        slice
            .iter()
            .zip(self.pattern.iter())
            .all(|(&byte, &pat)| pat.matches(byte))
    }

    /// Returns the first candidate position of `self.anchor` where `self.pattern` matches `image`.
    #[must_use]
    pub fn find_first(&self, image: &LoadedImage<'_>) -> Option<u16> {
        self.anchor
            .find_position(image, self.pattern.len(), |addr| {
                self.matches_at(image.mem, addr).then_some(addr)
            })
    }
}

// ===========================================================================
// Address sources, guards, hints, and patches
// ===========================================================================

/// Acceptance policy for a post-emulation pointer read ([`AddrSource::PointerAfterRun`]
/// or [`AddrSource::PointerRegAfterRun`]).
///
/// Named variants keep [`AddrSource`] and [`Hints`] `PartialEq + Eq` without comparing
/// function pointers.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PointerGuard {
    /// Accepts the adjusted pointer value unconditionally.
    None,
    /// Requires `raw > start_addr` and
    /// `adjusted >= start_addr && adjusted <= detected_end.saturating_add(slack)`.
    NearDetectedEnd {
        /// Maximum allowed positive distance past `detected_end` (typically `512`).
        slack: u16,
    },
    /// Requires `raw > start_addr`, `raw < 0xFFFF`, and `adjusted >= start_addr`.
    McCrackenEndOfProgram,
    /// Requires `adjusted >= 0x0200 && adjusted <= detected_end` (above zero page and stack page).
    ValidStart,
}

impl PointerGuard {
    /// Returns `true` if `self` accepts `raw` (word read from memory plus any [`CpuReg`] offset)
    /// and `adjusted` (`raw.wrapping_add_signed(adjust)`) for `start_addr` and `detected_end`.
    #[must_use]
    pub const fn accepts(
        self,
        raw: u16,
        adjusted: u16,
        start_addr: u16,
        detected_end: u16,
    ) -> bool {
        match self {
            Self::None => true,
            Self::NearDetectedEnd { slack } => {
                raw > start_addr
                    && adjusted >= start_addr
                    && adjusted <= detected_end.saturating_add(slack)
            }
            Self::McCrackenEndOfProgram => {
                raw > start_addr && raw < 0xFFFF && adjusted >= start_addr
            }
            Self::ValidStart => adjusted >= 0x0200 && adjusted <= detected_end,
        }
    }
}

/// 6502 8-bit CPU data/index register used as a post-emulation pointer offset
/// (corresponds to `unp64` `EA_USE_A`, `EA_USE_X`, and `EA_USE_Y`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CpuReg {
    /// Accumulator (`A`).
    A,
    /// X index register (`X`).
    X,
    /// Y index register (`Y`).
    Y,
}

impl CpuReg {
    /// Reads this register's 8-bit value from `regs`.
    #[must_use]
    pub const fn read(self, regs: Registers) -> u8 {
        match self {
            Self::A => regs.a,
            Self::X => regs.x,
            Self::Y => regs.y,
        }
    }
}

/// Declarative source for a 16-bit address hint in [`Hints`].
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddrSource {
    /// Fixed 16-bit constant address.
    Const(u16),
    /// Signed offset from [`TargetMachine::default_basic_start`].
    ///
    /// On C64 (`default_basic_start() == $0801`), `BasicStart(0)` resolves to `$0801`
    /// and `BasicStart(-1)` resolves to `$0800`. Offsets outside `0..=$FFFF` resolve to `None`.
    BasicStart(i16),
    /// Little-endian 16-bit word read from `mem` at `anchor_addr + from_match`
    /// (returns `None` on negative underflow or out-of-bounds read).
    OperandLe {
        /// Signed byte offset from the primary signature match address (`anchor_addr`).
        from_match: isize,
    },
    /// Little-endian 16-bit word read from `mem` at a fixed absolute address (no `$FFFF` wrap).
    AbsoluteLe(u16),
    /// 16-bit word formed from separate low and high bytes relative to `anchor_addr`
    /// (for example, `LDA #<addr` followed by `LDA #>addr`).
    SplitBytes {
        /// Signed byte offset from `anchor_addr` to the low byte.
        lo_from_match: isize,
        /// Signed byte offset from `anchor_addr` to the high byte.
        hi_from_match: isize,
    },
    /// Little-endian 16-bit word read from `mem[ptr_addr]` and `mem[ptr_addr.wrapping_add(1)]`
    /// after emulation finishes, adjusted by `adjust` and checked against `guard`.
    PointerAfterRun {
        /// Zero-page or RAM address of the low byte (high byte at `ptr_addr.wrapping_add(1)`).
        ptr_addr: u16,
        /// Signed adjustment added to the raw pointer (for example, `-1` for inclusive end).
        adjust: i16,
        /// Acceptance guard checked before overriding the bound.
        guard: PointerGuard,
    },
    /// Little-endian 16-bit word read from `mem[ptr_addr]` and `mem[ptr_addr.wrapping_add(1)]`
    /// after emulation finishes. Adds CPU register `reg`, applies `adjust`, and checks `guard`
    /// (`unp64` `EA_USE_A` / `EA_USE_X` / `EA_USE_Y`).
    ///
    /// Sums above `$1_0000` return `None`. An exact sum of `$1_0000` does not wrap to `0`, so
    /// `adjust: -1` yields `$FFFF` before [`PointerGuard`] validation.
    PointerRegAfterRun {
        /// Zero-page or RAM address of the low byte (high byte at `ptr_addr.wrapping_add(1)`).
        ptr_addr: u16,
        /// CPU register added (`u16::from(reg)`) to the raw pointer before `adjust`.
        reg: CpuReg,
        /// Signed adjustment added after the register offset (for example, `-1` for inclusive end).
        adjust: i16,
        /// Acceptance guard checked before overriding the bound.
        guard: PointerGuard,
    },
}

/// Reads a little-endian `u16` from `mem` at `ptr_addr` (low byte) and
/// `ptr_addr.wrapping_add(1)` (high byte), returning `None` if either byte is out of bounds.
#[must_use]
pub fn read_u16_le_wrapping(mem: &[u8], ptr_addr: u16) -> Option<u16> {
    let lo = *mem.get(usize::from(ptr_addr))?;
    let hi = *mem.get(usize::from(ptr_addr.wrapping_add(1)))?;
    Some(u16::from_le_bytes([lo, hi]))
}

impl AddrSource {
    /// Returns the zero-page or RAM pointer address when this source is a post-run pointer
    /// ([`Self::PointerAfterRun`] or [`Self::PointerRegAfterRun`]).
    #[must_use]
    pub const fn pointer_addr(self) -> Option<u16> {
        match self {
            Self::PointerAfterRun { ptr_addr, .. } | Self::PointerRegAfterRun { ptr_addr, .. } => {
                Some(ptr_addr)
            }
            Self::Const(_)
            | Self::BasicStart(_)
            | Self::OperandLe { .. }
            | Self::AbsoluteLe(_)
            | Self::SplitBytes { .. } => None,
        }
    }

    /// Returns the [`PointerGuard`] policy when `self` is a post-run pointer.
    #[must_use]
    pub const fn pointer_guard(self) -> Option<PointerGuard> {
        match self {
            Self::PointerAfterRun { guard, .. } | Self::PointerRegAfterRun { guard, .. } => {
                Some(guard)
            }
            Self::Const(_)
            | Self::BasicStart(_)
            | Self::OperandLe { .. }
            | Self::AbsoluteLe(_)
            | Self::SplitBytes { .. } => None,
        }
    }

    /// Returns a copy of `self` with its [`PointerGuard`] replaced by `new_guard` when
    /// `self` is a post-run pointer, or returns `self` unchanged otherwise.
    #[must_use]
    pub const fn with_guard(self, new_guard: PointerGuard) -> Self {
        match self {
            Self::PointerAfterRun {
                ptr_addr, adjust, ..
            } => Self::PointerAfterRun {
                ptr_addr,
                adjust,
                guard: new_guard,
            },
            Self::PointerRegAfterRun {
                ptr_addr,
                reg,
                adjust,
                ..
            } => Self::PointerRegAfterRun {
                ptr_addr,
                reg,
                adjust,
                guard: new_guard,
            },
            other => other,
        }
    }

    /// Resolves a detection-time (static) [`AddrSource`] against `image` and `anchor_addr`.
    ///
    /// Returns `None` for [`Self::PointerAfterRun`], [`Self::PointerRegAfterRun`], or
    /// if an offset is out of bounds.
    #[must_use]
    pub fn resolve_static(self, image: &LoadedImage<'_>, anchor_addr: u16) -> Option<u16> {
        match self {
            Self::Const(addr) => Some(addr),
            Self::BasicStart(offset) => {
                let base = i32::from(image.system.default_basic_start());
                let target = base + i32::from(offset);
                u16::try_from(target).ok()
            }
            Self::OperandLe { from_match } => {
                let target = isize::try_from(anchor_addr).ok()?.checked_add(from_match)?;
                let idx = usize::try_from(target).ok()?;
                image.read_u16_le(idx)
            }
            Self::AbsoluteLe(addr) => image.read_u16_le(usize::from(addr)),
            Self::SplitBytes {
                lo_from_match,
                hi_from_match,
            } => {
                let base = isize::try_from(anchor_addr).ok()?;
                let lo_idx = usize::try_from(base.checked_add(lo_from_match)?).ok()?;
                let hi_idx = usize::try_from(base.checked_add(hi_from_match)?).ok()?;
                let lo = image.read_u8(lo_idx)?;
                let hi = image.read_u8(hi_idx)?;
                Some(u16::from_le_bytes([lo, hi]))
            }
            Self::PointerAfterRun { .. } | Self::PointerRegAfterRun { .. } => None,
        }
    }

    /// Resolves a post-emulation (runtime) [`AddrSource`] from final `mem`,
    /// the current `(start_addr, detected_end)` bounds, and exit CPU `regs`.
    ///
    /// Returns `Some(addr)` unconditionally for [`Self::Const`] and `None` for static-only
    /// variants. For [`Self::PointerRegAfterRun`], it rejects sums above `$1_0000` and keeps
    /// an exact `$1_0000` sum unwrapped so `adjust: -1` resolves `$FFFF` before guard evaluation.
    #[must_use]
    pub fn resolve_post_run_with_regs(
        self,
        mem: &[u8],
        start_addr: u16,
        detected_end: u16,
        regs: Registers,
    ) -> Option<u16> {
        match self {
            Self::Const(addr) => Some(addr),
            Self::PointerAfterRun {
                ptr_addr,
                adjust,
                guard,
            } => {
                let raw = read_u16_le_wrapping(mem, ptr_addr)?;
                let adjusted = raw.wrapping_add_signed(adjust);
                guard
                    .accepts(raw, adjusted, start_addr, detected_end)
                    .then_some(adjusted)
            }
            Self::PointerRegAfterRun {
                ptr_addr,
                reg,
                adjust,
                guard,
            } => {
                let raw_u32 =
                    u32::from(read_u16_le_wrapping(mem, ptr_addr)?) + u32::from(reg.read(regs));
                if raw_u32 > 0x1_0000 {
                    return None;
                }
                if let Ok(raw) = u16::try_from(raw_u32) {
                    let adjusted = raw.wrapping_add_signed(adjust);
                    return guard
                        .accepts(raw, adjusted, start_addr, detected_end)
                        .then_some(adjusted);
                }
                // `raw_u32 == 0x1_0000` (e.g., `$FFF0 + $10` ending at `$FFFF` with `adjust = -1`):
                // apply guards without wrapping `raw` to `0x0000`.
                let adjusted_i32 = i32::try_from(raw_u32).ok()? + i32::from(adjust);
                let adjusted = u16::try_from(adjusted_i32).ok()?;
                let accepted = match guard {
                    PointerGuard::None => true,
                    PointerGuard::NearDetectedEnd { slack } => {
                        adjusted >= start_addr && adjusted <= detected_end.saturating_add(slack)
                    }
                    PointerGuard::McCrackenEndOfProgram => false,
                    PointerGuard::ValidStart => adjusted >= 0x0200 && adjusted <= detected_end,
                };
                accepted.then_some(adjusted)
            }
            Self::BasicStart(_)
            | Self::OperandLe { .. }
            | Self::AbsoluteLe(_)
            | Self::SplitBytes { .. } => None,
        }
    }

    /// Resolves a post-emulation (runtime) [`AddrSource`] from final `mem` and
    /// the current `(start_addr, detected_end)` bounds using zeroed registers.
    #[must_use]
    pub fn resolve_post_run(self, mem: &[u8], start_addr: u16, detected_end: u16) -> Option<u16> {
        self.resolve_post_run_with_regs(mem, start_addr, detected_end, Registers::default())
    }
}

/// Address and execution hints from a [`PackerSpec`].
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hints {
    /// Depacker stub start address ([`Phase::FindDepacker`] to [`Phase::Decompress`] trigger).
    pub dep_addr: Option<AddrSource>,
    /// Unpacked output start address override.
    pub start_addr: Option<AddrSource>,
    /// Unpacked output end address override (constant, operand, or post-run pointer).
    pub end_addr: Option<AddrSource>,
    /// Unpacked program entry point override.
    pub entry_point: Option<AddrSource>,
    /// Forced initial entry point overriding the BASIC `SYS` line (unp64 `Forced`).
    pub forced_entry: Option<AddrSource>,
    /// When `true`, [`Phase::Decompress`] exits only when `pc == ret_addr` rather than
    /// `pc >= ret_addr` (unp64 `RtAFrc`).
    pub exact_return: bool,
}

impl Hints {
    /// All-empty [`Hints`] constant for struct update syntax (`..Hints::NONE`).
    pub const NONE: Self = Self {
        dep_addr: None,
        start_addr: None,
        end_addr: None,
        entry_point: None,
        forced_entry: None,
        exact_return: false,
    };
}

impl Default for Hints {
    fn default() -> Self {
        Self::NONE
    }
}

/// Target address for a pre-emulation [`MemoryPatch`].
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatchAddr {
    /// Fixed absolute 16-bit memory address.
    Absolute(u16),
    /// Signed offset relative to the primary signature match address (`anchor_addr`).
    FromMatch(isize),
}

impl PatchAddr {
    /// Resolves this patch address to a 16-bit memory address from `anchor_addr`,
    /// returning `None` if the signed offset falls outside `0..=$FFFF`.
    #[must_use]
    pub fn resolve(self, anchor_addr: u16) -> Option<u16> {
        match self {
            Self::Absolute(addr) => Some(addr),
            Self::FromMatch(offset) => {
                let target = isize::try_from(anchor_addr).ok()?.checked_add(offset)?;
                u16::try_from(target).ok()
            }
        }
    }
}

/// A pre-emulation RAM modification declared by a [`PackerSpec`].
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryPatch {
    /// Target address for `bytes`.
    pub addr: PatchAddr,
    /// Optional guard byte. When `Some(expected)`, [`Self::apply`] writes `bytes` only if
    /// the first target byte equals `expected` (for example, Antiram conditional patch).
    pub expected: Option<u8>,
    /// Replacement byte sequence written into `mem` before the snapshot.
    pub bytes: &'static [u8],
}

impl MemoryPatch {
    /// Applies this patch to `mem` when `self.bytes` is non-empty, the resolved range
    /// fits within `mem` and `0..=$FFFF`, and `self.expected` (if any) matches the first byte.
    ///
    /// Returns `true` if the patch modifies `mem`.
    pub fn apply(&self, mem: &mut [u8], anchor_addr: u16) -> bool {
        if self.bytes.is_empty() {
            return false;
        }
        let Some(target_addr) = self.addr.resolve(anchor_addr) else {
            return false;
        };
        let start = usize::from(target_addr);
        let Some(end) = start.checked_add(self.bytes.len()) else {
            return false;
        };
        if end > 0x1_0000 {
            return false;
        }
        let Some(dest) = mem.get_mut(start..end) else {
            return false;
        };
        if let Some(expected_byte) = self.expected
            && dest[0] != expected_byte
        {
            return false;
        }
        dest.copy_from_slice(self.bytes);
        true
    }
}

// ===========================================================================
// LoadedImage, SignatureMatch, ResolvedSpec, PackerSpec
// ===========================================================================

/// Read-only view of a loaded binary image inspected during packer detection.
#[non_exhaustive]
#[derive(Debug, Clone, Copy)]
pub struct LoadedImage<'mem> {
    /// Memory buffer (typically a 64 KB system memory image).
    pub mem: &'mem [u8],
    /// Load address (origin) of the binary.
    pub load_addr: u16,
    /// Exclusive end address bound passed to packer detection (wraps to `0x0000` at `$FFFF`).
    pub load_end: u16,
    /// Target machine system profile.
    pub system: TargetMachine,
}

impl<'mem> LoadedImage<'mem> {
    /// Creates a new [`LoadedImage`] view.
    #[must_use]
    pub const fn new(
        mem: &'mem [u8],
        load_addr: u16,
        load_end: u16,
        system: TargetMachine,
    ) -> Self {
        Self {
            mem,
            load_addr,
            load_end,
            system,
        }
    }

    /// Creates a [`LoadedImage`] view for [`TargetMachine::C64`].
    #[must_use]
    pub const fn for_c64(mem: &'mem [u8], load_addr: u16, load_end: u16) -> Self {
        Self {
            mem,
            load_addr,
            load_end,
            system: TargetMachine::C64,
        }
    }

    /// Returns the exclusive end bound as a `usize`.
    ///
    /// When a binary reaches `$FFFF` inclusive, `load_addr.wrapping_add(len)` wraps
    /// `load_end` to `0x0000`. This method returns `0x1_0000` in that case.
    #[must_use]
    pub const fn effective_load_end(&self) -> usize {
        if self.load_end == 0 && self.load_addr > 0 {
            0x1_0000
        } else {
            self.load_end as usize
        }
    }

    /// Reads one byte at `addr`, returning `None` if `addr >= self.mem.len()`.
    #[must_use]
    pub fn read_u8(&self, addr: usize) -> Option<u8> {
        self.mem.get(addr).copied()
    }

    /// Reads a little-endian `u16` at `addr`, returning `None` if `addr + 1 >= self.mem.len()`.
    #[must_use]
    pub fn read_u16_le(&self, addr: usize) -> Option<u16> {
        let end = addr.checked_add(2)?;
        let bytes = self.mem.get(addr..end)?;
        Some(u16::from_le_bytes([bytes[0], bytes[1]]))
    }

    /// Reads a little-endian `u32` at `addr`, returning `None` if `addr + 3 >= self.mem.len()`.
    #[must_use]
    pub fn read_u32_le(&self, addr: usize) -> Option<u32> {
        let end = addr.checked_add(4)?;
        let bytes = self.mem.get(addr..end)?;
        Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }
}

/// Detection-time output from a [`PackerSpec`] (either static or via [`PackerSpec::resolve`]).
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolvedSpec {
    /// Optional display-name override (when `None`, [`PackerSpec::name`] applies).
    pub name: Option<&'static str>,
    /// Effective hints for this match.
    pub hints: Hints,
    /// Effective pre-emulation memory patches for this match.
    pub patches: &'static [MemoryPatch],
}

impl ResolvedSpec {
    /// Creates a [`ResolvedSpec`] with `hints` and no display-name override or patches.
    #[must_use]
    pub const fn from_hints(hints: Hints) -> Self {
        Self {
            name: None,
            hints,
            patches: &[],
        }
    }

    /// Creates a [`ResolvedSpec`] with a display-name override and `hints`.
    #[must_use]
    pub const fn named(name: &'static str, hints: Hints) -> Self {
        Self {
            name: Some(name),
            hints,
            patches: &[],
        }
    }

    /// Creates a [`ResolvedSpec`] with a display-name override, `hints`, and pre-emulation `patches`.
    #[must_use]
    pub const fn with_patches(
        name: &'static str,
        hints: Hints,
        patches: &'static [MemoryPatch],
    ) -> Self {
        Self {
            name: Some(name),
            hints,
            patches,
        }
    }
}

/// Result of matching a [`PackerSpec`] against a [`LoadedImage`].
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SignatureMatch {
    /// Identifier of the matched [`PackerSpec`].
    pub spec_id: PackerId,
    /// Effective display name of the matched packer (`resolved.name.unwrap_or(spec.name)`).
    pub spec_name: &'static str,
    /// Matched address of the primary signature (`signatures[0]`, or `load_addr` if `signatures` is empty).
    pub anchor_addr: u16,
    /// Effective hints, patches, and optional name override for this match.
    pub resolved: ResolvedSpec,
}

/// Returns `true` if `actual` matches the allowed system entry `allowed`.
///
/// [`TargetMachine::Custom`] is distinct from [`TargetMachine::C64`] under derived equality,
/// matching the sandbox's internal ROM trap table and memory bus.
#[must_use]
pub fn system_matches(allowed: TargetMachine, actual: TargetMachine) -> bool {
    allowed == actual
}

/// Function pointer signature for [`PackerSpec::resolve`].
pub type ResolveFn = fn(&LoadedImage<'_>, &SignatureMatch) -> Option<ResolvedSpec>;

/// Function pointer signature for [`PackerSpec::hooks`].
pub type HooksFactory = fn(&LoadedImage<'_>, &SignatureMatch) -> Box<dyn PackerHooks>;

/// Declarative specification of a binary packer variant.
///
/// Derives `Debug`, `Clone`, and `Copy`, and omits `PartialEq` and `Eq` to avoid
/// function-pointer comparisons on `resolve` and `hooks`. Compare specs by [`Self::id`]
/// or [`std::ptr::eq`].
#[derive(Debug, Clone, Copy)]
pub struct PackerSpec {
    /// Stable identifier (for example, `"eagle"` or `"exomizer.v3"`).
    pub id: PackerId,
    /// Default human-readable display name (for example, `"Eagle Cruncher"`).
    pub name: &'static str,
    /// Detection priority in strictly increasing registry order (lower values run first).
    pub priority: u16,
    /// Target systems on which this spec can match.
    pub systems: &'static [TargetMachine],
    /// Optional upper bound on `image.load_addr` (for example, `Some(0x0801)` or `Some(0x080B)`).
    pub load_addr_max: Option<u16>,
    /// Signatures that must all match before `resolve` runs.
    pub signatures: &'static [Signature],
    /// Static hints used when `resolve` is `None`.
    pub hints: Hints,
    /// Static pre-emulation patches used when `resolve` is `None`.
    pub patches: &'static [MemoryPatch],
    /// Optional per-position detection callback for computed operands or secondary scans.
    ///
    /// Runs at each candidate position of `signatures[0].anchor` where all `signatures`
    /// match. Returning `None` advances to the next candidate position.
    pub resolve: Option<ResolveFn>,
    /// Optional factory that creates emulation-time [`PackerHooks`].
    pub hooks: Option<HooksFactory>,
    /// Minimal synthetic payload bytes placed at `fixture_load_addr` for registry self-tests.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fixture: &'static [u8],
    /// Load address where self-tests place `fixture` in memory.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fixture_load_addr: u16,
}

impl PackerSpec {
    /// Evaluates whether this [`PackerSpec`] matches `image`.
    ///
    /// Detection checks:
    /// 1. `image.system` matches at least one entry in `self.systems` via [`system_matches`].
    /// 2. `image.load_addr <= max_load` when `self.load_addr_max` is `Some(max_load)`.
    /// 3. If `self.signatures` is empty, calls `self.resolve` with `anchor_addr = image.load_addr`.
    ///    Otherwise, tests each candidate position of `self.signatures[0]` where all signatures
    ///    match, advancing if `self.resolve` returns `None`.
    #[must_use]
    pub fn detect(&self, image: &LoadedImage<'_>) -> Option<SignatureMatch> {
        if !self
            .systems
            .iter()
            .any(|&allowed| system_matches(allowed, image.system))
        {
            return None;
        }

        if let Some(max_load) = self.load_addr_max
            && image.load_addr > max_load
        {
            return None;
        }

        let default_resolved = ResolvedSpec {
            name: Some(self.name),
            hints: self.hints,
            patches: self.patches,
        };

        let Some((first_sig, rest_sigs)) = self.signatures.split_first() else {
            // A spec with no declarative signatures uses `resolve` directly.
            let resolve_fn = self.resolve?;
            let prelim = SignatureMatch {
                spec_id: self.id,
                spec_name: self.name,
                anchor_addr: image.load_addr,
                resolved: default_resolved,
            };
            let resolved = resolve_fn(image, &prelim)?;
            return Some(SignatureMatch {
                spec_name: resolved.name.unwrap_or(self.name),
                resolved,
                ..prelim
            });
        };

        // Secondary signatures do not depend on the primary anchor position.
        // Evaluate them at most once after the first primary hit.
        let mut secondaries_matched: Option<bool> = None;

        first_sig
            .anchor
            .find_position(image, first_sig.pattern.len(), |pos| {
                if !first_sig.matches_at(image.mem, pos) {
                    return None;
                }

                let all_sec_match = *secondaries_matched.get_or_insert_with(|| {
                    rest_sigs.iter().all(|sig| sig.find_first(image).is_some())
                });
                if !all_sec_match {
                    return None;
                }

                let prelim = SignatureMatch {
                    spec_id: self.id,
                    spec_name: self.name,
                    anchor_addr: pos,
                    resolved: default_resolved,
                };

                match self.resolve {
                    None => Some(prelim),
                    Some(resolve_fn) => {
                        let resolved = resolve_fn(image, &prelim)?;
                        Some(SignatureMatch {
                            spec_name: resolved.name.unwrap_or(self.name),
                            resolved,
                            ..prelim
                        })
                    }
                }
            })
    }

    /// Builds a 64 KB memory buffer with `self.fixture` loaded at `self.fixture_load_addr`.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn build_fixture_memory(&self) -> FixtureMemory {
        let mut mem = vec![0u8; 0x1_0000];
        let start = usize::from(self.fixture_load_addr);
        let copy_len = self.fixture.len().min(0x1_0000_usize.saturating_sub(start));
        mem[start..start + copy_len].copy_from_slice(&self.fixture[..copy_len]);
        let load_end = self.fixture_load_addr.wrapping_add(copy_len as u16);
        FixtureMemory {
            mem,
            load_addr: self.fixture_load_addr,
            load_end,
        }
    }
}

/// 64 KB memory buffer initialized with a packer's synthetic fixture payload.
#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FixtureMemory {
    /// Full 64 KB RAM image with the fixture bytes copied at [`Self::load_addr`].
    pub(crate) mem: Vec<u8>,
    /// Inclusive 16-bit load address where the fixture begins.
    pub(crate) load_addr: u16,
    /// Exclusive 16-bit end address after the copied fixture payload.
    pub(crate) load_end: u16,
}

// ===========================================================================
// Emulation-time hook facade (`PackerHooks`, `StepContext`, `RefineContext`)
// ===========================================================================

/// Value copy of the 6502 CPU registers exposed to [`StepContext`] and [`RefineContext`].
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Registers {
    /// Accumulator (`A`).
    pub a: u8,
    /// Index register `X`.
    pub x: u8,
    /// Index register `Y`.
    pub y: u8,
    /// Stack pointer (`SP`).
    pub sp: u8,
}

/// Per-instruction context passed to [`PackerHooks::on_step`].
///
/// Provides a value copy of the CPU registers (`registers`), side-effect-free RAM reads
/// ([`Self::peek`]), and combined write-bitmap clearing ([`Self::forget_writes`]).
pub struct StepContext<'emu> {
    /// Current 6502 program counter.
    pub pc: u16,
    /// Current emulation stage ([`Phase::FindDepacker`] or [`Phase::Decompress`]).
    pub phase: Phase,
    /// Value copy of the CPU registers (`A`, `X`, `Y`, `SP`). Mutating this copy
    /// does not modify the emulated CPU.
    pub registers: Registers,
    bus: &'emu mut UnpackerMemory,
}

impl Debug for StepContext<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StepContext")
            .field("pc", &self.pc)
            .field("phase", &self.phase)
            .field("registers", &self.registers)
            .finish_non_exhaustive()
    }
}

impl<'emu> StepContext<'emu> {
    /// Creates a [`StepContext`] from `bus`, `pc`, `phase`, and `registers`.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn new(
        bus: &'emu mut UnpackerMemory,
        pc: u16,
        phase: Phase,
        registers: Registers,
    ) -> Self {
        Self {
            pc,
            phase,
            registers,
            bus,
        }
    }

    /// Creates a [`StepContext`] snapshot from the live `cpu` and `phase`.
    #[must_use]
    pub(crate) fn from_cpu(cpu: &'emu mut CPU<UnpackerMemory, Nmos6502>, phase: Phase) -> Self {
        let pc = cpu.registers.program_counter;
        let registers = Registers {
            a: cpu.registers.accumulator,
            x: cpu.registers.index_x,
            y: cpu.registers.index_y,
            sp: cpu.registers.stack_pointer.0,
        };
        Self {
            pc,
            phase,
            registers,
            bus: &mut cpu.memory,
        }
    }

    /// Reads the raw RAM byte at `addr` directly from emulator memory without invoking
    /// the memory bus.
    ///
    /// Does not advance `total_cycles` or CIA timers, and reads underlying RAM at ROM
    /// and I/O addresses.
    #[must_use]
    pub fn peek(&self, addr: u16) -> u8 {
        self.bus.mem.get(usize::from(addr)).copied().unwrap_or(0)
    }

    /// Clears combined write-tracking flags (`written`) for every address in `range`.
    /// Does not modify `written_phase2`.
    pub fn forget_writes(&mut self, range: RangeInclusive<u16>) {
        let start = usize::from(*range.start());
        let end = usize::from(*range.end());
        if start <= end {
            let clamped_end = end.min(self.bus.written.len().saturating_sub(1));
            if let Some(slice) = self.bus.written.get_mut(start..=clamped_end) {
                slice.fill(false);
            }
        }
    }

    /// Test-only accessor for `engine.rs` invariant unit tests.
    #[cfg(test)]
    pub(crate) fn bus_mut(&mut self) -> &mut UnpackerMemory {
        self.bus
    }
}

/// Read-only post-emulation state passed to [`PackerHooks::refine`].
#[non_exhaustive]
#[derive(Debug, Clone, Copy)]
pub struct RefineContext<'emu> {
    /// Final 64 KB emulated RAM image.
    pub mem: &'emu [u8],
    /// Pre-emulation 64 KB RAM snapshot.
    pub snapshot: &'emu [u8],
    /// Per-byte write tracking across both emulation phases (`written`).
    pub written: &'emu [bool],
    /// Target machine system profile.
    pub system: TargetMachine,
    /// CPU registers when emulation stopped.
    pub registers: Registers,
}

/// Mutable output range bounds and entry point refined by [`PackerHooks::refine`].
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bounds {
    /// Inclusive start address of the unpacked output range.
    pub start_addr: u16,
    /// Inclusive end address of the unpacked output range.
    pub end_addr: u16,
    /// Resolved program entry point.
    pub entry_point: u16,
}

/// Fast-path filter indicating when [`PackerHooks::on_step`] must be invoked during `phase`.
///
/// Returning [`StepFilter::Never`] or [`StepFilter::OpcodePair`] lets the hot emulation loop
/// skip [`StepContext`] construction and dynamic dispatch on non-matching instructions.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StepFilter {
    /// Never invoke [`PackerHooks::on_step`] in this phase.
    #[default]
    Never,
    /// Only invoke [`PackerHooks::on_step`] when the opcode byte at `pc` matches either value.
    OpcodePair(u8, u8),
    /// Invoke [`PackerHooks::on_step`] on every instruction in this phase.
    Always,
}

/// Optional emulation-time lifecycle hooks for a [`PackerSpec`].
///
/// Requires `Debug + Send` and does not require `Sync` so hook state can live in a
/// plain struct owned per unpack run.
pub trait PackerHooks: Debug + Send {
    /// Returns a [`StepFilter`] indicating whether [`Self::on_step`] should be called in `phase`.
    ///
    /// Defaults to [`StepFilter::Never`] so hooks that only implement [`Self::refine`]
    /// incur zero per-instruction overhead. Any implementation that overrides
    /// [`Self::on_step`] must also override [`Self::step_filter`].
    #[must_use]
    fn step_filter(&self, _phase: Phase) -> StepFilter {
        StepFilter::Never
    }

    /// Runs once per matching instruction step during emulation when [`Self::step_filter`]
    /// matches the current phase and opcode.
    fn on_step(&mut self, _ctx: &mut StepContext<'_>) {}

    /// Runs after emulation finishes to refine the output bounds or entry point.
    fn refine(&self, _ctx: &RefineContext<'_>, _bounds: &mut Bounds) {}
}

// ===========================================================================
// Unit Tests
// ===========================================================================

#[cfg(test)]
mod tests {
    use std::borrow::Cow;
    use std::cell::Cell;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::thread;

    use super::*;

    /// `Pat::Byte(v)` matches only the exact byte `v` across all 256 possible values.
    #[test]
    fn pat_byte_matches_only_exact_value() {
        for expected in 0u8..=u8::MAX {
            let pat = Pat::Byte(expected);
            for actual in 0u8..=u8::MAX {
                assert_eq!(
                    pat.matches(actual),
                    actual == expected,
                    "expected={expected:#04X}, actual={actual:#04X}"
                );
            }
        }
    }

    /// `Pat::Any` matches all 256 byte values.
    #[test]
    fn pat_any_matches_all_values() {
        for actual in 0u8..=u8::MAX {
            assert!(Pat::Any.matches(actual), "actual={actual:#04X}");
        }
    }

    /// `Pat::Mask` matches when `(byte & mask) == eq`, including TBC `& 0xFD == 0x84`.
    #[test]
    fn pat_mask_exhaustive() {
        // TBC Multicompactor mask (`tbc.rs`) matches only 0x84 and 0x86.
        let tbc = Pat::Mask {
            mask: 0xFD,
            eq: 0x84,
        };
        let matched: Vec<u8> = (0u8..=u8::MAX).filter(|&b| tbc.matches(b)).collect();
        assert_eq!(matched, vec![0x84, 0x86]);

        // Zero mask with eq 0 matches everything. Bits outside mask match nothing.
        let all = Pat::Mask {
            mask: 0x00,
            eq: 0x00,
        };
        let impossible = Pat::Mask {
            mask: 0xFD,
            eq: 0x86,
        };
        for b in 0u8..=u8::MAX {
            assert!(all.matches(b), "byte={b:#04X}");
            assert!(!impossible.matches(b), "byte={b:#04X}");
        }
    }

    /// `Pat::OneOf` matches when the byte is in the candidate slice.
    #[test]
    fn pat_one_of_exhaustive() {
        let exo = Pat::OneOf(&[0x34, 0x50]);
        let cruel = Pat::OneOf(&[0x1A, 0x1F, 0x20]);
        for b in 0u8..=u8::MAX {
            assert_eq!(exo.matches(b), b == 0x34 || b == 0x50, "byte={b:#04X}");
            assert_eq!(
                cruel.matches(b),
                b == 0x1A || b == 0x1F || b == 0x20,
                "byte={b:#04X}"
            );
        }
    }

    /// `Pat::OneOf(&[])` never matches any byte value.
    #[test]
    fn pat_one_of_empty_never_matches() {
        let empty = Pat::OneOf(&[]);
        for b in 0u8..=u8::MAX {
            assert!(!empty.matches(b), "byte={b:#04X}");
        }
    }

    /// `sig!` expands byte literals, `_`/`__` wildcards, `[...]` alternatives, and `(mask, eq)` pairs.
    #[test]
    fn sig_macro_expands_bytes_and_wildcards() {
        const EAGLE: &[Pat] = sig![0x78 0xA2 __ 0xBD _ __ 0x9D 0x00 0x01 0xD0 0xFC 0x4C 0x00 0x01];
        const MIXED: &[Pat] = sig![0x78, [0x34, 0x37], (0xFD, 0x84), __];

        assert_eq!(
            EAGLE,
            &[
                Pat::Byte(0x78),
                Pat::Byte(0xA2),
                Pat::Any,
                Pat::Byte(0xBD),
                Pat::Any,
                Pat::Any,
                Pat::Byte(0x9D),
                Pat::Byte(0x00),
                Pat::Byte(0x01),
                Pat::Byte(0xD0),
                Pat::Byte(0xFC),
                Pat::Byte(0x4C),
                Pat::Byte(0x00),
                Pat::Byte(0x01),
            ]
        );

        assert_eq!(
            MIXED,
            &[
                Pat::Byte(0x78),
                Pat::OneOf(&[0x34, 0x37]),
                Pat::Mask {
                    mask: 0xFD,
                    eq: 0x84
                },
                Pat::Any,
            ]
        );
    }

    /// A signature extending past the end of `mem` or across `$FFFF` does not match or panic.
    #[test]
    fn signature_past_end_of_memory_does_not_match_or_panic() {
        let sig = Signature {
            anchor: Anchor::Absolute(0x080D),
            pattern: sig![0x78, 0xA2, 0x00, 0xBD],
        };

        // Short buffer ending before 0x080D + 4.
        let short = vec![0x78; 0x080F];
        let image_short = LoadedImage::for_c64(&short, 0x0801, 0x080F);
        assert!(sig.find_first(&image_short).is_none());

        // 64 KB buffer with signature anchored at $FFFE requiring 4 bytes (crosses $FFFF).
        let mut full = vec![0u8; 0x1_0000];
        full[0xFFFE] = 0x78;
        full[0xFFFF] = 0xA2;
        let wrap_sig = Signature {
            anchor: Anchor::Absolute(0xFFFE),
            pattern: sig![0x78, 0xA2, 0x00, 0x00],
        };
        let image_full = LoadedImage::for_c64(&full, 0x0801, 0xFFFF);
        assert!(wrap_sig.find_first(&image_full).is_none());
    }

    /// `Anchor::BasicStart` resolves relative to `system.default_basic_start()` on each system.
    #[test]
    fn anchor_basic_start_offset_per_system() {
        let sig = Signature {
            anchor: Anchor::BasicStart { offset: 0x0C },
            pattern: sig![0x78, 0xA9, 0x34],
        };

        let cases = [
            (TargetMachine::C64, 0x080D_u16),
            (TargetMachine::C128, 0x1C0D_u16),
            (TargetMachine::Vic20, 0x100D_u16),
            (TargetMachine::Plus4, 0x100D_u16),
            (TargetMachine::C16, 0x100D_u16),
            (TargetMachine::Pet20, 0x040D_u16),
            (TargetMachine::Pet40, 0x040D_u16),
            (TargetMachine::C1541, 0x000C_u16),
        ];

        for (system, expected_addr) in cases {
            let mut mem = vec![0u8; 0x1_0000];
            let idx = usize::from(expected_addr);
            mem[idx..idx + 3].copy_from_slice(&[0x78, 0xA9, 0x34]);
            let image = LoadedImage::new(&mem, system.default_basic_start(), 0x2000, system);
            assert_eq!(sig.find_first(&image), Some(expected_addr), "{system}");

            // Placing bytes only at C64's $080D does not match on systems with a different BASIC start.
            if expected_addr != 0x080D {
                let mut wrong_mem = vec![0u8; 0x1_0000];
                wrong_mem[0x080D..0x0810].copy_from_slice(&[0x78, 0xA9, 0x34]);
                let wrong_img =
                    LoadedImage::new(&wrong_mem, system.default_basic_start(), 0x2000, system);
                assert_eq!(sig.find_first(&wrong_img), None, "{system}");
            }
        }

        // Overflowing `default_basic_start() + offset` returns `None` and does not panic.
        let overflow_sig = Signature {
            anchor: Anchor::BasicStart { offset: 0xFFFF },
            pattern: sig![0x00],
        };
        let mem = vec![0u8; 0x1_0000];
        let image = LoadedImage::for_c64(&mem, 0x0801, 0x1000);
        assert_eq!(overflow_sig.find_first(&image), None);
    }

    /// `Anchor::Absolute` matches only at the exact fixed address.
    #[test]
    fn anchor_absolute() {
        let sig = Signature {
            anchor: Anchor::Absolute(0x0810),
            pattern: sig![0x78, 0xA9, 0x34],
        };
        let mut mem = vec![0u8; 0x1_0000];
        mem[0x080F..0x0812].copy_from_slice(&[0x78, 0xA9, 0x34]);
        let image = LoadedImage::for_c64(&mem, 0x0801, 0x1000);
        assert_eq!(sig.find_first(&image), None);

        mem.fill(0);
        mem[0x0810..0x0813].copy_from_slice(&[0x78, 0xA9, 0x34]);
        let image = LoadedImage::for_c64(&mem, 0x1000, 0x2000);
        assert_eq!(sig.find_first(&image), Some(0x0810));
    }

    /// `Anchor::Window(0x0810..=0x0840)` includes both endpoints and scans ascending.
    #[test]
    fn anchor_window_bounds_inclusive_like_mc_cracken() {
        let sig = Signature {
            anchor: Anchor::Window(0x0810..=0x0840),
            pattern: sig![0xA9, __, 0x85, __, 0xA0, 0x00, 0xC6, 0xAF],
        };
        let bytes = [0xA9, 0x01, 0x85, 0x02, 0xA0, 0x00, 0xC6, 0xAF];

        for (pos, expected) in [
            (0x080F_usize, None),
            (0x0810_usize, Some(0x0810)),
            (0x0828_usize, Some(0x0828)),
            (0x0840_usize, Some(0x0840)),
            (0x0841_usize, None),
        ] {
            let mut mem = vec![0u8; 0x1_0000];
            mem[pos..pos + bytes.len()].copy_from_slice(&bytes);
            let image = LoadedImage::for_c64(&mem, 0x0801, 0x1000);
            assert_eq!(sig.find_first(&image), expected, "pos={pos:#06X}");
        }
    }

    /// `Anchor::ScanFromLoad` scans forward from `load_addr` up to `load_addr + max_offset`.
    #[test]
    fn anchor_scan_from_load() {
        let sig = Signature {
            anchor: Anchor::ScanFromLoad { max_offset: 0x20 },
            pattern: sig![0xDE, 0xAD, 0xBE, 0xEF],
        };
        let pat = [0xDE, 0xAD, 0xBE, 0xEF];

        for (offset, expected) in [
            (0x00_usize, Some(0x0801)),
            (0x10_usize, Some(0x0811)),
            (0x20_usize, Some(0x0821)),
            (0x21_usize, None),
        ] {
            let mut mem = vec![0u8; 0x1_0000];
            let addr = 0x0801 + offset;
            mem[addr..addr + 4].copy_from_slice(&pat);
            let image = LoadedImage::for_c64(&mem, 0x0801, 0x0900);
            assert_eq!(sig.find_first(&image), expected, "offset={offset:#04X}");
        }

        // Wrapped load_end (0x0000) when binary reaches $FFFF still scans forward.
        let mut mem = vec![0u8; 0x1_0000];
        mem[0x0811..0x0815].copy_from_slice(&pat);
        let wrapped = LoadedImage::for_c64(&mem, 0x0801, 0x0000);
        assert_eq!(sig.find_first(&wrapped), Some(0x0811));
    }

    /// `Anchor::ScanBackFromEnd` scans descending from `effective_load_end() - pattern.len()`.
    #[test]
    fn anchor_scan_back_from_end_descending() {
        let sig = Signature {
            anchor: Anchor::ScanBackFromEnd { max_offset: 0x80 },
            pattern: sig![0xC8, 0xC0, [0x34, 0x50], 0xD0],
        };
        let mut mem = vec![0u8; 0x1_0000];
        // Place matches at both $0890 and $08D0 within the backward window from load_end = $0900.
        mem[0x0890..0x0894].copy_from_slice(&[0xC8, 0xC0, 0x34, 0xD0]);
        mem[0x08D0..0x08D4].copy_from_slice(&[0xC8, 0xC0, 0x50, 0xD0]);
        let image = LoadedImage::for_c64(&mem, 0x0801, 0x0900);
        // Descending scan finds the higher address ($08D0) first.
        assert_eq!(sig.find_first(&image), Some(0x08D0));

        // A match further back than `max_offset` ($08FC - $80 = $087C) is not reached.
        mem.fill(0);
        mem[0x0850..0x0854].copy_from_slice(&[0xC8, 0xC0, 0x34, 0xD0]);
        let image = LoadedImage::for_c64(&mem, 0x0801, 0x0900);
        assert_eq!(sig.find_first(&image), None);

        // When a binary reaches $FFFF, `load_end` wraps to 0x0000 and scans down from $FFFC.
        mem.fill(0);
        mem[0xFFFC..=0xFFFF].copy_from_slice(&[0xC8, 0xC0, 0x34, 0xD0]);
        let wrapped = LoadedImage::for_c64(&mem, 0x0801, 0x0000);
        assert_eq!(sig.find_first(&wrapped), Some(0xFFFC));
    }

    /// `Anchor::Candidates` probes candidate anchors in exact slice order.
    #[test]
    fn anchor_candidates_in_order() {
        const CANDIDATES: [Anchor; 2] = [Anchor::Absolute(0x080D), Anchor::Absolute(0x080F)];
        let sig = Signature {
            anchor: Anchor::Candidates(&CANDIDATES),
            pattern: sig![0x78, 0xA2],
        };

        // Only second candidate present -> matches 0x080F.
        let mut mem = vec![0u8; 0x1_0000];
        mem[0x080F..0x0811].copy_from_slice(&[0x78, 0xA2]);
        let image = LoadedImage::for_c64(&mem, 0x0801, 0x0900);
        assert_eq!(sig.find_first(&image), Some(0x080F));

        // Both candidates present -> first candidate (0x080D) wins.
        mem[0x080D..0x080F].copy_from_slice(&[0x78, 0xA2]);
        let image = LoadedImage::for_c64(&mem, 0x0801, 0x0900);
        assert_eq!(sig.find_first(&image), Some(0x080D));
    }

    /// When `resolve` returns `None` at the first matching anchor position, scanning
    /// continues to the next matching position in the anchor window.
    #[test]
    fn resolve_none_moves_to_next_position() {
        fn eca_like_resolve(
            image: &LoadedImage<'_>,
            sig_match: &SignatureMatch,
        ) -> Option<ResolvedSpec> {
            let p = usize::from(sig_match.anchor_addr);
            // Position-dependent check: require mem[p + 4] == (p & 0xFF) as u8.
            if image.read_u8(p + 4)? == (p & 0xFF) as u8 {
                Some(ResolvedSpec::from_hints(Hints {
                    dep_addr: Some(AddrSource::Const(sig_match.anchor_addr)),
                    ..Hints::NONE
                }))
            } else {
                None
            }
        }

        const SIGS: [Signature; 1] = [Signature {
            anchor: Anchor::Window(0x080D..=0x0830),
            pattern: sig![0x2A, 0x2A, 0x2A, 0x2A],
        }];
        let spec = PackerSpec {
            id: "test.eca_continue",
            name: "Test ECA",
            priority: 1,
            systems: &[TargetMachine::C64],
            load_addr_max: None,
            signatures: &SIGS,
            hints: Hints::NONE,
            patches: &[],
            resolve: Some(eca_like_resolve),
            hooks: None,
            fixture: &[],
            fixture_load_addr: 0x0801,
        };

        let mut mem = vec![0u8; 0x1_0000];
        // Position $0810 matches the 4-byte signature, but fails position-dependent byte ($FF != $10).
        mem[0x0810..0x0814].copy_from_slice(&[0x2A, 0x2A, 0x2A, 0x2A]);
        mem[0x0814] = 0xFF;
        // Position $0822 matches both the signature and the position-dependent byte ($22).
        mem[0x0822..0x0826].copy_from_slice(&[0x2A, 0x2A, 0x2A, 0x2A]);
        mem[0x0826] = 0x22;

        let image = LoadedImage::for_c64(&mem, 0x0801, 0x0900);
        let matched = spec.detect(&image).expect("second candidate must match");
        assert_eq!(matched.anchor_addr, 0x0822);
        assert_eq!(
            matched.resolved.hints.dep_addr,
            Some(AddrSource::Const(0x0822))
        );
    }

    /// When `resolve` returns `None` at every matching anchor position, `detect` returns `None`.
    #[test]
    fn resolve_none_everywhere_rejects_spec() {
        fn always_none(_: &LoadedImage<'_>, _: &SignatureMatch) -> Option<ResolvedSpec> {
            None
        }

        const SIGS: [Signature; 1] = [Signature {
            anchor: Anchor::Window(0x080D..=0x0820),
            pattern: sig![0x2A, 0x2A],
        }];
        let spec = PackerSpec {
            id: "test.reject",
            name: "Test Reject",
            priority: 1,
            systems: &[TargetMachine::C64],
            load_addr_max: None,
            signatures: &SIGS,
            hints: Hints::NONE,
            patches: &[],
            resolve: Some(always_none),
            hooks: None,
            fixture: &[],
            fixture_load_addr: 0x0801,
        };

        let mut mem = vec![0u8; 0x1_0000];
        mem[0x0810..0x0812].copy_from_slice(&[0x2A, 0x2A]);
        mem[0x0818..0x081A].copy_from_slice(&[0x2A, 0x2A]);
        let image = LoadedImage::for_c64(&mem, 0x0801, 0x0900);
        assert!(spec.detect(&image).is_none());
    }

    /// `resolve` runs only after all declarative `signatures` match.
    #[test]
    fn resolve_runs_only_after_all_signatures_match() {
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        #[allow(clippy::unnecessary_wraps)] // Signature must match ResolveFn.
        fn counting_resolve(_: &LoadedImage<'_>, m: &SignatureMatch) -> Option<ResolvedSpec> {
            CALLS.fetch_add(1, Ordering::SeqCst);
            Some(m.resolved)
        }

        const SIGS: [Signature; 2] = [
            Signature {
                anchor: Anchor::Absolute(0x080D),
                pattern: sig![0x78, 0xA9],
            },
            Signature {
                anchor: Anchor::Absolute(0x0820),
                pattern: sig![0x4C, 0x00, 0x01],
            },
        ];
        let spec = PackerSpec {
            id: "test.all_sigs_before_resolve",
            name: "Test",
            priority: 1,
            systems: &[TargetMachine::C64],
            load_addr_max: None,
            signatures: &SIGS,
            hints: Hints::NONE,
            patches: &[],
            resolve: Some(counting_resolve),
            hooks: None,
            fixture: &[],
            fixture_load_addr: 0x0801,
        };

        CALLS.store(0, Ordering::SeqCst);
        let mut mem = vec![0u8; 0x1_0000];
        // Only signature 0 matches -> resolve must not run.
        mem[0x080D..0x080F].copy_from_slice(&[0x78, 0xA9]);
        let image = LoadedImage::for_c64(&mem, 0x0801, 0x0900);
        assert!(spec.detect(&image).is_none());
        assert_eq!(CALLS.load(Ordering::SeqCst), 0);

        // Both signatures match -> resolve runs once.
        mem[0x0820..0x0823].copy_from_slice(&[0x4C, 0x00, 0x01]);
        let image = LoadedImage::for_c64(&mem, 0x0801, 0x0900);
        assert!(spec.detect(&image).is_some());
        assert_eq!(CALLS.load(Ordering::SeqCst), 1);
    }

    /// A spec with multiple `Signature`s requires every one of them to match.
    #[test]
    fn multiple_signatures_all_required() {
        const SIGS: [Signature; 3] = [
            Signature {
                anchor: Anchor::Absolute(0x080D),
                pattern: sig![0x78, 0xA0, 0x00],
            },
            Signature {
                anchor: Anchor::Absolute(0x081D),
                pattern: sig![0x4C, 0x00, 0xFF],
            },
            Signature {
                anchor: Anchor::Absolute(0x082D),
                pattern: sig![0xA5, 0xAF, 0xC9],
            },
        ];
        let spec = PackerSpec {
            id: "test.multi_sig",
            name: "Multi Signature Packer",
            priority: 1,
            systems: &[TargetMachine::C64],
            load_addr_max: None,
            signatures: &SIGS,
            hints: Hints::NONE,
            patches: &[],
            resolve: None,
            hooks: None,
            fixture: &[],
            fixture_load_addr: 0x0801,
        };

        let mut mem = vec![0u8; 0x1_0000];
        mem[0x080D..0x0810].copy_from_slice(&[0x78, 0xA0, 0x00]);
        mem[0x081D..0x0820].copy_from_slice(&[0x4C, 0x00, 0xFF]);
        let image = LoadedImage::for_c64(&mem, 0x0801, 0x0900);
        assert!(spec.detect(&image).is_none());

        mem[0x082D..0x0830].copy_from_slice(&[0xA5, 0xAF, 0xC9]);
        let image = LoadedImage::for_c64(&mem, 0x0801, 0x0900);
        let m = spec.detect(&image).expect("all 3 signatures present");
        assert_eq!(m.anchor_addr, 0x080D);
    }

    /// Hints and name returned by `resolve` replace the static fields on `PackerSpec`.
    #[test]
    fn resolve_hints_replace_static_hints() {
        const PATCHES: [MemoryPatch; 1] = [MemoryPatch {
            addr: PatchAddr::Absolute(0x080B),
            expected: None,
            bytes: &[0xA2],
        }];
        #[allow(clippy::unnecessary_wraps)] // Signature must match ResolveFn.
        fn custom_resolve(_: &LoadedImage<'_>, _: &SignatureMatch) -> Option<ResolvedSpec> {
            Some(ResolvedSpec {
                name: Some("Dynamic Variant"),
                hints: Hints {
                    dep_addr: Some(AddrSource::Const(0x0134)),
                    entry_point: Some(AddrSource::Const(0x2000)),
                    exact_return: true,
                    ..Hints::NONE
                },
                patches: &PATCHES,
            })
        }

        const SIGS: [Signature; 1] = [Signature {
            anchor: Anchor::Absolute(0x080D),
            pattern: sig![0x78],
        }];
        let spec = PackerSpec {
            id: "test.replace_hints",
            name: "Static Name",
            priority: 1,
            systems: &[TargetMachine::C64],
            load_addr_max: None,
            signatures: &SIGS,
            hints: Hints {
                dep_addr: Some(AddrSource::Const(0x0100)),
                start_addr: Some(AddrSource::BasicStart(0)),
                ..Hints::NONE
            },
            patches: &[],
            resolve: Some(custom_resolve),
            hooks: None,
            fixture: &[],
            fixture_load_addr: 0x0801,
        };

        let mut mem = vec![0u8; 0x1_0000];
        mem[0x080D] = 0x78;
        let image = LoadedImage::for_c64(&mem, 0x0801, 0x0900);
        let m = spec.detect(&image).expect("matches");
        assert_eq!(m.spec_name, "Dynamic Variant");
        assert_eq!(m.resolved.hints.dep_addr, Some(AddrSource::Const(0x0134)));
        assert_eq!(m.resolved.hints.start_addr, None);
        assert_eq!(
            m.resolved.hints.entry_point,
            Some(AddrSource::Const(0x2000))
        );
        assert!(m.resolved.hints.exact_return);
        assert_eq!(m.resolved.patches, &PATCHES);
    }

    /// `AddrSource::BasicStart(i16)` resolves signed offsets from `default_basic_start()`.
    #[test]
    fn addr_source_basic_start_signed_offsets() {
        let mem = [0u8; 16];
        let c64 = LoadedImage::for_c64(&mem, 0x0801, 0x0810);
        assert_eq!(
            AddrSource::BasicStart(-1).resolve_static(&c64, 0x080D),
            Some(0x0800)
        );
        assert_eq!(
            AddrSource::BasicStart(0).resolve_static(&c64, 0x080D),
            Some(0x0801)
        );
        assert_eq!(
            AddrSource::BasicStart(0x0C).resolve_static(&c64, 0x080D),
            Some(0x080D)
        );
        assert_eq!(
            AddrSource::BasicStart(-0x0801).resolve_static(&c64, 0x080D),
            Some(0x0000)
        );

        let c128 = LoadedImage::new(&mem, 0x1C01, 0x1C10, TargetMachine::C128);
        assert_eq!(
            AddrSource::BasicStart(-1).resolve_static(&c128, 0x1C0D),
            Some(0x1C00)
        );
        assert_eq!(
            AddrSource::BasicStart(0).resolve_static(&c128, 0x1C0D),
            Some(0x1C01)
        );
    }

    /// `AddrSource::BasicStart(i16)` returns `None` when the signed offset is outside `0..=$FFFF`.
    #[test]
    fn addr_source_basic_start_out_of_range_is_none() {
        let mem = [0u8; 16];
        // On C64 `default_basic_start` is `$0801`. `-0x0802` underflows below `$0000`.
        let c64 = LoadedImage::for_c64(&mem, 0x0801, 0x0810);
        assert_eq!(
            AddrSource::BasicStart(-0x0802).resolve_static(&c64, 0x080D),
            None
        );
        assert_eq!(
            AddrSource::BasicStart(i16::MIN).resolve_static(&c64, 0x080D),
            None
        );

        // Drive systems have `default_basic_start == $0000`. Any negative offset underflows.
        let c1541 = LoadedImage::new(&mem, 0x0000, 0x0010, TargetMachine::C1541);
        assert_eq!(
            AddrSource::BasicStart(-1).resolve_static(&c1541, 0x0000),
            None
        );
        assert_eq!(
            AddrSource::BasicStart(0).resolve_static(&c1541, 0x0000),
            Some(0x0000)
        );
    }

    /// `AddrSource::Const` returns its constant 16-bit address.
    #[test]
    fn addr_source_const() {
        let mem = [0u8; 16];
        let image = LoadedImage::for_c64(&mem, 0x0801, 0x0810);
        for addr in [0x0000_u16, 0x0002, 0x0100, 0x0801, 0xFF00, 0xFFFF] {
            assert_eq!(
                AddrSource::Const(addr).resolve_static(&image, 0x080D),
                Some(addr)
            );
        }
    }

    /// `AddrSource::OperandLe` reads a little-endian word at `anchor_addr + from_match`.
    #[test]
    fn addr_source_operand_little_endian() {
        let mut mem = vec![0u8; 0x1_0000];
        // TinyCrunch entry at $080D + 0x29 = $0836: $0911 (LE: 11 09).
        mem[0x0836] = 0x11;
        mem[0x0837] = 0x09;
        // Negative offset at $080D - 5 = $0808: $1234 (LE: 34 12).
        mem[0x0808] = 0x34;
        mem[0x0809] = 0x12;

        let image = LoadedImage::for_c64(&mem, 0x0801, 0x0900);
        assert_eq!(
            AddrSource::OperandLe { from_match: 0x29 }.resolve_static(&image, 0x080D),
            Some(0x0911)
        );
        assert_eq!(
            AddrSource::OperandLe { from_match: -5 }.resolve_static(&image, 0x080D),
            Some(0x1234)
        );
        assert_eq!(
            AddrSource::AbsoluteLe(0x0836).resolve_static(&image, 0x080D),
            Some(0x0911)
        );

        // Out-of-bounds negative and past-end offsets return None.
        assert_eq!(
            AddrSource::OperandLe {
                from_match: -0x0900
            }
            .resolve_static(&image, 0x080D),
            None
        );
        assert_eq!(
            AddrSource::OperandLe { from_match: 0 }.resolve_static(&image, 0xFFFF),
            None
        );
    }

    /// `AddrSource::PointerAfterRun` reads a little-endian word with `wrapping_add(1)` and applies `adjust`.
    #[test]
    fn pointer_after_run_reads_le_with_adjust_and_wraps() {
        let mut mem = vec![0u8; 0x1_0000];
        mem[0x00FA] = 0x00;
        mem[0x00FB] = 0x32; // $3200

        let src_minus_1 = AddrSource::PointerAfterRun {
            ptr_addr: 0x00FA,
            adjust: -1,
            guard: PointerGuard::None,
        };
        assert_eq!(
            src_minus_1.resolve_post_run(&mem, 0x0800, 0x31FF),
            Some(0x31FF)
        );

        let src_plus_2 = AddrSource::PointerAfterRun {
            ptr_addr: 0x00FA,
            adjust: 2,
            guard: PointerGuard::None,
        };
        assert_eq!(
            src_plus_2.resolve_post_run(&mem, 0x0800, 0x31FF),
            Some(0x3202)
        );

        // Wrapping at $FFFF: low byte at $FFFF, high byte at $0000.
        mem[0xFFFF] = 0x34;
        mem[0x0000] = 0x12; // $1234
        let src_wrap = AddrSource::PointerAfterRun {
            ptr_addr: 0xFFFF,
            adjust: -1,
            guard: PointerGuard::None,
        };
        assert_eq!(
            src_wrap.resolve_post_run(&mem, 0x0800, 0x1233),
            Some(0x1233)
        );
    }

    /// `PointerGuard::NearDetectedEnd` requires `raw > start_addr` and `adjusted <= detected_end + slack`.
    #[test]
    fn pointer_guard_near_detected_end() {
        let mut mem = vec![0u8; 0x1_0000];
        let src = AddrSource::PointerAfterRun {
            ptr_addr: 0x00FA,
            adjust: -1,
            guard: PointerGuard::NearDetectedEnd { slack: 512 },
        };

        // Within slack: detected_end = $3000, slack = $0200 -> max adjusted = $3200 (raw = $3201).
        mem[0x00FA] = 0x01;
        mem[0x00FB] = 0x32;
        assert_eq!(src.resolve_post_run(&mem, 0x0800, 0x3000), Some(0x3200));

        // 1 byte beyond slack (raw = $3202, adjusted = $3201 > $3200) -> rejected.
        mem[0x00FA] = 0x02;
        mem[0x00FB] = 0x32;
        assert_eq!(src.resolve_post_run(&mem, 0x0800, 0x3000), None);

        // At or below start_addr (raw = $0800) -> rejected.
        mem[0x00FA] = 0x00;
        mem[0x00FB] = 0x08;
        assert_eq!(src.resolve_post_run(&mem, 0x0800, 0x3000), None);
    }

    /// `PointerGuard::McCrackenEndOfProgram` requires `start_addr < raw < $FFFF`.
    #[test]
    fn pointer_guard_mccracken_matches_legacy() {
        let mut mem = vec![0u8; 0x1_0000];
        let src = AddrSource::PointerAfterRun {
            ptr_addr: 0x00AE,
            adjust: -1,
            guard: PointerGuard::McCrackenEndOfProgram,
        };

        for (raw, start_addr, expected) in [
            (0x0000_u16, 0x0800_u16, None),
            (0x0800_u16, 0x0800_u16, None),
            (0x0801_u16, 0x0800_u16, Some(0x0800)),
            (0x9D1A_u16, 0x0800_u16, Some(0x9D19)),
            (0xFFFE_u16, 0x0800_u16, Some(0xFFFD)),
            (0xFFFF_u16, 0x0800_u16, None),
        ] {
            let [lo, hi] = raw.to_le_bytes();
            mem[0x00AE] = lo;
            mem[0x00AF] = hi;
            assert_eq!(
                src.resolve_post_run(&mem, start_addr, 0x1000),
                expected,
                "raw={raw:#06X}, start={start_addr:#06X}"
            );
        }
    }

    /// `PointerGuard::ValidStart` requires `0x0200 <= adjusted <= detected_end`.
    #[test]
    fn pointer_guard_valid_start() {
        let mut mem = vec![0u8; 0x1_0000];
        let src = AddrSource::PointerAfterRun {
            ptr_addr: 0x00FA,
            adjust: 0,
            guard: PointerGuard::ValidStart,
        };

        for (val, detected_end, expected) in [
            (0x0000_u16, 0x3000_u16, None),
            (0x01FF_u16, 0x3000_u16, None),
            (0x0200_u16, 0x3000_u16, Some(0x0200)),
            (0x0801_u16, 0x3000_u16, Some(0x0801)),
            (0x3000_u16, 0x3000_u16, Some(0x3000)),
            (0x3001_u16, 0x3000_u16, None),
        ] {
            let [lo, hi] = val.to_le_bytes();
            mem[0x00FA] = lo;
            mem[0x00FB] = hi;
            assert_eq!(
                src.resolve_post_run(&mem, 0x0800, detected_end),
                expected,
                "val={val:#06X}, detected_end={detected_end:#06X}"
            );
        }
    }

    /// `AddrSource::SplitBytes` combines separate low and high bytes relative to `anchor_addr`.
    #[test]
    fn split_bytes_resolves_lo_and_hi_offsets() {
        let mut mem = vec![0u8; 0x1_0000];
        mem[0x0847] = 0x34;
        mem[0x0858] = 0x12;
        let image = LoadedImage::for_c64(&mem, 0x0801, 0x0900);

        let src = AddrSource::SplitBytes {
            lo_from_match: 0x3A,
            hi_from_match: 0x4B,
        };
        assert_eq!(src.resolve_static(&image, 0x080D), Some(0x1234));
        assert_eq!(
            src.resolve_post_run(&mem, 0x0800, 0x2000),
            None,
            "SplitBytes is static-only"
        );
        // Underflow on negative anchor offset yields None cleanly.
        assert_eq!(
            AddrSource::SplitBytes {
                lo_from_match: -2,
                hi_from_match: 0
            }
            .resolve_static(&image, 0x0001),
            None
        );
    }

    /// `AddrSource::PointerRegAfterRun` adds `CpuReg` before `adjust` and honors `guard`.
    #[test]
    fn pointer_reg_after_run_adds_cpu_reg_and_adjust() {
        let mut mem = vec![0u8; 0x1_0000];
        mem[0x00FE] = 0x00;
        mem[0x00FF] = 0x20; // $2000

        let regs = Registers {
            a: 0x03,
            x: 0x05,
            y: 0x07,
            sp: 0xF6,
        };
        assert_eq!(CpuReg::A.read(regs), 0x03);
        assert_eq!(CpuReg::X.read(regs), 0x05);
        assert_eq!(CpuReg::Y.read(regs), 0x07);

        let src_x = AddrSource::PointerRegAfterRun {
            ptr_addr: 0x00FE,
            reg: CpuReg::X,
            adjust: -1,
            guard: PointerGuard::NearDetectedEnd { slack: 512 },
        };
        // $2000 + X(5) - 1 = $2004
        assert_eq!(
            src_x.resolve_post_run_with_regs(&mem, 0x0800, 0x2000, regs),
            Some(0x2004)
        );
        // `CpuReg::A` and `CpuReg::Y` offsets:
        let src_a = AddrSource::PointerRegAfterRun {
            ptr_addr: 0x00FE,
            reg: CpuReg::A,
            adjust: -1,
            guard: PointerGuard::NearDetectedEnd { slack: 512 },
        };
        let src_y = AddrSource::PointerRegAfterRun {
            ptr_addr: 0x00FE,
            reg: CpuReg::Y,
            adjust: 0,
            guard: PointerGuard::NearDetectedEnd { slack: 512 },
        };
        assert_eq!(
            src_a.resolve_post_run_with_regs(&mem, 0x0800, 0x2000, regs),
            Some(0x2002)
        );
        assert_eq!(
            src_y.resolve_post_run_with_regs(&mem, 0x0800, 0x2000, regs),
            Some(0x2007)
        );

        assert_eq!(src_x.pointer_addr(), Some(0x00FE));
        assert_eq!(
            src_x.pointer_guard(),
            Some(PointerGuard::NearDetectedEnd { slack: 512 })
        );
        assert_eq!(AddrSource::Const(0x0801).pointer_guard(), None);
        assert_eq!(
            src_x.with_guard(PointerGuard::None),
            AddrSource::PointerRegAfterRun {
                ptr_addr: 0x00FE,
                reg: CpuReg::X,
                adjust: -1,
                guard: PointerGuard::None,
            }
        );

        // Pointer wrapping at `$FFFF` -> `$0000` (and `$00FF..=$0100`):
        mem[0x00FF] = 0x10;
        mem[0x0100] = 0x20;
        let zp_ff = AddrSource::PointerRegAfterRun {
            ptr_addr: 0x00FF,
            reg: CpuReg::Y,
            adjust: -1,
            guard: PointerGuard::NearDetectedEnd { slack: 512 },
        };
        assert_eq!(
            zp_ff.resolve_post_run_with_regs(&mem, 0x0800, 0x2000, regs),
            Some(0x2016)
        );
        mem[0xFFFF] = 0x20;
        mem[0x0000] = 0x20;
        let top_ff = AddrSource::PointerAfterRun {
            ptr_addr: 0xFFFF,
            adjust: -1,
            guard: PointerGuard::NearDetectedEnd { slack: 512 },
        };
        assert_eq!(top_ff.resolve_post_run(&mem, 0x0800, 0x2000), Some(0x201F));

        // Exact `$1_0000` (`$FFF0 + X($10)`) with `adjust: -1` resolves `$FFFF` without wrapping `raw` to `0`.
        // `McCrackenEndOfProgram` rejects `$1_0000` (`>= $FFFF`), and `resolve_post_run_with_regs` rejects
        // sums above `$1_0000` (`$FFF0 + X($20)`).
        mem[0x00FE] = 0xF0;
        mem[0x00FF] = 0xFF; // $FFF0
        let boundary_regs = Registers {
            a: 0,
            x: 0x10,
            y: 0x20,
            sp: 0xF6,
        };
        assert_eq!(
            src_x.resolve_post_run_with_regs(&mem, 0x0800, 0xFE00, boundary_regs),
            Some(0xFFFF)
        );
        assert_eq!(
            src_x
                .with_guard(PointerGuard::McCrackenEndOfProgram)
                .resolve_post_run_with_regs(&mem, 0x0800, 0xFE00, boundary_regs),
            None
        );
        assert_eq!(
            AddrSource::PointerRegAfterRun {
                ptr_addr: 0x00FE,
                reg: CpuReg::Y,
                adjust: -1,
                guard: PointerGuard::NearDetectedEnd { slack: 512 },
            }
            .resolve_post_run_with_regs(&mem, 0x0800, 0xFE00, boundary_regs),
            None
        );

        // `adjust: 0` resolves exact raw pointer without subtracting 1.
        mem[0x00FE] = 0x00;
        mem[0x00FF] = 0x20; // $2000
        let src_zero_adjust = AddrSource::PointerAfterRun {
            ptr_addr: 0x00FE,
            adjust: 0,
            guard: PointerGuard::NearDetectedEnd { slack: 512 },
        };
        assert_eq!(
            src_zero_adjust.resolve_post_run(&mem, 0x0800, 0x2000),
            Some(0x2000)
        );
    }

    /// `Hints::NONE` has all `Option` fields set to `None` and `exact_return == false`.
    #[test]
    fn hints_none_is_all_none() {
        let none = Hints::NONE;
        assert_eq!(none.dep_addr, None);
        assert_eq!(none.start_addr, None);
        assert_eq!(none.end_addr, None);
        assert_eq!(none.entry_point, None);
        assert_eq!(none.forced_entry, None);
        assert!(!none.exact_return);
        assert_eq!(Hints::default(), Hints::NONE);
    }

    /// `PackerSpec` systems gating uses `TargetMachine::is_c64()` / equality.
    #[test]
    fn systems_gate_uses_is_c64_predicate() {
        const SIGS: [Signature; 1] = [Signature {
            anchor: Anchor::Absolute(0x080D),
            pattern: sig![0x78],
        }];
        let spec = PackerSpec {
            id: "test.c64_only",
            name: "C64 Only",
            priority: 1,
            systems: &[TargetMachine::C64],
            load_addr_max: None,
            signatures: &SIGS,
            hints: Hints::NONE,
            patches: &[],
            resolve: None,
            hooks: None,
            fixture: &[0x78],
            fixture_load_addr: 0x080D,
        };

        let mut mem = vec![0u8; 0x1_0000];
        mem[0x080D] = 0x78;

        // Standard C64 matches.
        let c64_img = LoadedImage::new(&mem, 0x0801, 0x0900, TargetMachine::C64);
        assert!(spec.detect(&c64_img).is_some());

        // Custom does not match C64.
        let custom = TargetMachine::Custom;
        assert_ne!(custom, TargetMachine::C64);
        assert!(!custom.is_c64());
        let custom_img = LoadedImage::new(&mem, 0x0801, 0x0900, custom);
        assert!(spec.detect(&custom_img).is_none());
    }

    /// `StepContext::peek` reads raw `C64Bus::mem` even when ROM or I/O is banked in.
    #[test]
    fn step_context_peek_reads_raw_ram() {
        let basic_rom = Some(Cow::Owned(vec![0xAA; 0x2000]));
        let kernal_rom = Some(Cow::Owned(vec![0xBB; 0x2000]));
        let char_rom = Some(Cow::Owned(vec![0xCC; 0x1000]));
        let mut bus = UnpackerMemory::new(TargetMachine::C64, basic_rom, kernal_rom, char_rom);
        // Bank in BASIC ROM ($A000), KERNAL ROM ($E000), and I/O ($D000).
        bus.mem[0x00] = 0x2F;
        bus.mem[0x01] = 0x37;
        // Write distinct values to underlying RAM under ROM and I/O ranges.
        bus.mem[0xA000] = 0x11;
        bus.mem[0xD012] = 0x22;
        bus.mem[0xDC04] = 0x33;
        bus.mem[0xE000] = 0x44;
        bus.mem[0xFFFF] = 0x55;

        let ctx = StepContext::new(&mut bus, 0x080D, Phase::Decompress, Registers::default());
        assert_eq!(ctx.peek(0xA000), 0x11);
        assert_eq!(ctx.peek(0xD012), 0x22);
        assert_eq!(ctx.peek(0xDC04), 0x33);
        assert_eq!(ctx.peek(0xE000), 0x44);
        assert_eq!(ctx.peek(0xFFFF), 0x55);
    }

    /// `StepContext::peek` does not advance `total_cycles` or CIA timers.
    #[test]
    fn step_context_peek_does_not_advance_cycles_or_cia() {
        let mut bus = UnpackerMemory::new(TargetMachine::C64, None, None, None);
        bus.mem[0x00] = 0x2F;
        bus.mem[0x01] = 0x37;
        bus.total_cycles = 1234;
        let cia1_before = format!("{:?}", bus.cia1);
        let cia2_before = format!("{:?}", bus.cia2);

        let ctx = StepContext::new(&mut bus, 0x0100, Phase::Decompress, Registers::default());
        for addr in [
            0x0000_u16, 0x00FE, 0x0100, 0x080D, 0xA000, 0xD011, 0xD012, 0xDC04, 0xDC0D, 0xDD04,
            0xE000, 0xFFFF,
        ] {
            let _ = ctx.peek(addr);
        }

        assert_eq!(bus.total_cycles, 1234);
        assert_eq!(format!("{:?}", bus.cia1), cia1_before);
        assert_eq!(format!("{:?}", bus.cia2), cia2_before);
    }

    /// `StepContext::forget_writes` clears `written` in `range` and never touches `written_phase2`.
    #[test]
    fn forget_writes_clears_written_only_in_range() {
        let mut bus = UnpackerMemory::new(TargetMachine::C64, None, None, None);
        bus.written.fill(true);
        bus.written_phase2.fill(true);

        {
            let mut ctx =
                StepContext::new(&mut bus, 0x0021, Phase::Decompress, Registers::default());
            ctx.forget_writes(0x4000..=0x7FFF);
        }

        for addr in 0..0x1_0000 {
            let in_forgotten = (0x4000..=0x7FFF).contains(&addr);
            assert_eq!(bus.written[addr], !in_forgotten, "written[{addr:#06X}]");
            assert!(
                bus.written_phase2[addr],
                "written_phase2[{addr:#06X}] must never be cleared"
            );
        }
    }

    /// `StepContext::registers` is a value copy. Mutating it does not mutate the CPU.
    #[test]
    fn step_context_registers_are_a_copy() {
        let bus = UnpackerMemory::new(TargetMachine::C64, None, None, None);
        let mut cpu = CPU::new(bus, Nmos6502);
        cpu.registers.program_counter = 0x080D;
        cpu.registers.accumulator = 0x12;
        cpu.registers.index_x = 0x34;
        cpu.registers.index_y = 0x56;
        cpu.registers.stack_pointer.0 = 0xF6;

        {
            let mut ctx = StepContext::from_cpu(&mut cpu, Phase::FindDepacker);
            assert_eq!(
                ctx.registers,
                Registers {
                    a: 0x12,
                    x: 0x34,
                    y: 0x56,
                    sp: 0xF6,
                }
            );
            ctx.registers.a = 0xFF;
            ctx.registers.x = 0xEE;
            ctx.registers.y = 0xDD;
            ctx.registers.sp = 0x00;
            ctx.pc = 0xFFFF;
            assert_eq!(ctx.registers.a, 0xFF);
            assert_eq!(ctx.registers.x, 0xEE);
            assert_eq!(ctx.registers.y, 0xDD);
            assert_eq!(ctx.registers.sp, 0x00);
            assert_eq!(ctx.pc, 0xFFFF);
        }

        assert_eq!(cpu.registers.program_counter, 0x080D);
        assert_eq!(cpu.registers.accumulator, 0x12);
        assert_eq!(cpu.registers.index_x, 0x34);
        assert_eq!(cpu.registers.index_y, 0x56);
        assert_eq!(cpu.registers.stack_pointer.0, 0xF6);
    }

    /// The `hooks` factory receives `(&LoadedImage, &SignatureMatch)` and can read image bytes.
    #[test]
    fn hooks_factory_receives_image() {
        #[derive(Debug)]
        struct RelocHook {
            reloc_start: u16,
        }
        impl PackerHooks for RelocHook {
            fn refine(&self, _ctx: &RefineContext<'_>, bounds: &mut Bounds) {
                bounds.end_addr = self.reloc_start;
            }
        }

        fn make_hooks(image: &LoadedImage<'_>, sig_match: &SignatureMatch) -> Box<dyn PackerHooks> {
            let q = usize::from(sig_match.anchor_addr);
            let reloc_start = image.read_u16_le(q + 0x10).unwrap_or(0);
            Box::new(RelocHook { reloc_start })
        }

        const SIGS: [Signature; 1] = [Signature {
            anchor: Anchor::BasicStart { offset: 0x0C },
            pattern: sig![0x78, 0xA2],
        }];
        let spec = PackerSpec {
            id: "test.hooks_factory",
            name: "Test Hooks",
            priority: 1,
            systems: &[TargetMachine::C64],
            load_addr_max: Some(0x0801),
            signatures: &SIGS,
            hints: Hints::NONE,
            patches: &[],
            resolve: None,
            hooks: Some(make_hooks),
            fixture: &[],
            fixture_load_addr: 0x0801,
        };

        let mut mem = vec![0u8; 0x1_0000];
        mem[0x080D] = 0x78;
        mem[0x080E] = 0xA2;
        mem[0x081D] = 0x00;
        mem[0x081E] = 0x45; // reloc_start = $4500 at q + 0x10
        let image = LoadedImage::for_c64(&mem, 0x0801, 0x0900);
        let sig_match = spec.detect(&image).expect("spec matches");
        let hooks = (spec.hooks.expect("test spec should configure hooks"))(&image, &sig_match);

        let mut bounds = Bounds {
            start_addr: 0x0800,
            end_addr: 0x9FFF,
            entry_point: 0x080D,
        };
        let refine_ctx = RefineContext {
            mem: &mem,
            snapshot: &mem,
            written: &[false; 0x1_0000],
            system: TargetMachine::C64,
            registers: Registers::default(),
        };
        hooks.refine(&refine_ctx, &mut bounds);
        assert_eq!(bounds.end_addr, 0x4500);
    }

    /// `PackerHooks` is `Send` (and does not require `Sync`).
    #[test]
    fn packer_hooks_is_send() {
        #[derive(Debug)]
        struct NonSyncHook {
            // `Cell` is `Send` and not `Sync`.
            steps: Cell<u32>,
        }
        impl PackerHooks for NonSyncHook {
            fn on_step(&mut self, _ctx: &mut StepContext<'_>) {
                self.steps.set(self.steps.get() + 1);
            }
        }

        fn assert_send<T: Send>() {}
        assert_send::<Box<dyn PackerHooks>>();

        let mut boxed: Box<dyn PackerHooks> = Box::new(NonSyncHook {
            steps: Cell::new(0),
        });
        thread::scope(|s| {
            s.spawn(move || {
                let mut bus = UnpackerMemory::new(TargetMachine::C64, None, None, None);
                let mut ctx =
                    StepContext::new(&mut bus, 0x080D, Phase::FindDepacker, Registers::default());
                boxed.on_step(&mut ctx);
            });
        });
    }

    /// [`MemoryPatch`] with [`PatchAddr::Absolute`] writes `bytes` at the fixed address
    /// and rejects out-of-range or empty patches.
    #[test]
    fn patch_absolute_applied() {
        let patch = MemoryPatch {
            addr: PatchAddr::Absolute(0x080B),
            expected: None,
            bytes: &[0xA2, 0x34],
        };
        let mut mem = vec![0xEA_u8; 0x1_0000];
        assert!(patch.apply(&mut mem, 0x080C));
        assert_eq!(mem[0x080A], 0xEA);
        assert_eq!(&mem[0x080B..=0x080C], &[0xA2, 0x34]);
        assert_eq!(mem[0x080D], 0xEA);

        // Multi-byte patch crossing the 64 KB boundary (`0xFFFF..0x1_0001`) is rejected cleanly.
        let overflow_patch = MemoryPatch {
            addr: PatchAddr::Absolute(0xFFFF),
            expected: None,
            bytes: &[0x01, 0x02],
        };
        assert!(!overflow_patch.apply(&mut mem, 0x080C));
        assert_eq!(mem[0xFFFF], 0xEA);

        // Empty replacement slice is a no-op returning `false`.
        let empty_patch = MemoryPatch {
            addr: PatchAddr::Absolute(0x080B),
            expected: None,
            bytes: &[],
        };
        assert!(!empty_patch.apply(&mut mem, 0x080C));
    }

    /// [`PatchAddr::FromMatch`] resolves positive, zero, and negative signed offsets
    /// relative to `anchor_addr` and rejects offsets outside `0..=$FFFF`.
    #[test]
    fn patch_from_match_signed_offset() {
        let anchor_addr: u16 = 0x080C;

        let neg_patch = MemoryPatch {
            addr: PatchAddr::FromMatch(-1),
            expected: None,
            bytes: &[0xA2],
        };
        let zero_patch = MemoryPatch {
            addr: PatchAddr::FromMatch(0),
            expected: None,
            bytes: &[0x78],
        };
        let pos_patch = MemoryPatch {
            addr: PatchAddr::FromMatch(0x10),
            expected: None,
            bytes: &[0x4C, 0x00, 0x20],
        };

        let mut mem = vec![0u8; 0x1_0000];
        assert!(neg_patch.apply(&mut mem, anchor_addr));
        assert_eq!(mem[0x080B], 0xA2);

        assert!(zero_patch.apply(&mut mem, anchor_addr));
        assert_eq!(mem[0x080C], 0x78);

        assert!(pos_patch.apply(&mut mem, anchor_addr));
        assert_eq!(&mem[0x081C..=0x081E], &[0x4C, 0x00, 0x20]);

        // Underflow (`0x080C - 0x0900 < 0`) and overflow (`0x080C + 0x1_0000 > 0xFFFF`) fail.
        assert_eq!(PatchAddr::FromMatch(-0x0900).resolve(anchor_addr), None);
        assert_eq!(PatchAddr::FromMatch(0x1_0000).resolve(anchor_addr), None);
        let underflow_patch = MemoryPatch {
            addr: PatchAddr::FromMatch(-0x0900),
            expected: None,
            bytes: &[0xEA],
        };
        assert!(!underflow_patch.apply(&mut mem, anchor_addr));
    }

    /// [`MemoryPatch::expected`] guards the first target byte.
    /// When the byte at the resolved address differs from `expected`, [`MemoryPatch::apply`] skips the patch.
    #[test]
    fn patch_expected_mismatch_is_skipped() {
        let patch = MemoryPatch {
            addr: PatchAddr::Absolute(0x0911),
            expected: Some(0x20),
            bytes: &[0x2C],
        };

        let mut mem = vec![0u8; 0x1_0000];
        mem[0x0911] = 0x4C; // `JMP`, not `JSR` ($20)
        assert!(!patch.apply(&mut mem, 0x080D));
        assert_eq!(mem[0x0911], 0x4C, "mismatched expected byte must not patch");

        mem[0x0911] = 0x20; // `JSR` ($20) matches `expected`
        assert!(patch.apply(&mut mem, 0x080D));
        assert_eq!(
            mem[0x0911], 0x2C,
            "matching expected byte must apply patch (`JSR` -> `BIT`)"
        );
    }
}
