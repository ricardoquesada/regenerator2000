//! Core domain types for 6502 addresses, target systems, block types, labels, symbolic offsets,
//! and typed cross-references.

use super::address_map::{AddressMap, Location, RegionId};
pub use regenerator2000_unpacker::{IrqVector, TargetMachine};
use serde::de::{self, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::borrow::Borrow;
use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::convert::Infallible;
use std::fmt::{self, Display, LowerHex, UpperHex};
use std::hash::{Hash, Hasher};
use std::mem;
use std::ops::{Add, BitAnd, RangeInclusive, Rem, Shr, Sub};
use std::str::FromStr;

// =============================================================================
// TargetSystem Enum
// =============================================================================

/// Target 8-bit machine architecture identifier.
#[derive(Debug, Clone, Eq)]
#[non_exhaustive]
pub enum TargetSystem {
    /// Commodore 64 computer.
    C64,
    /// Commodore 128 computer.
    C128,
    /// Commodore VIC-20 computer.
    Vic20,
    /// Commodore PET 2001 computer with BASIC 2.0.
    Pet20,
    /// Commodore PET 4000 or 8000 computer with BASIC 4.0.
    Pet40,
    /// Commodore Plus/4 computer.
    Plus4,
    /// Commodore 16 computer.
    C16,
    /// Commodore 1541 disk drive.
    C1541,
    /// Commodore 1571 disk drive.
    C1571,
    /// Commodore 1581 disk drive.
    C1581,
    /// Custom machine architecture name.
    Custom(Box<str>),
}

/// Type alias for [`TargetSystem`].
pub type System = TargetSystem;

impl TargetSystem {
    /// Canonical display name for the Commodore 64.
    pub const C64_NAME: &'static str = "Commodore 64";
    /// Canonical display name for the Commodore 128.
    pub const C128_NAME: &'static str = "Commodore 128";
    /// Canonical display name for the Commodore VIC-20.
    pub const VIC20_NAME: &'static str = "Commodore VIC-20";
    /// Canonical display name for the Commodore PET 2001.
    pub const PET20_NAME: &'static str = "Commodore PET 2001";
    /// Canonical display name for the Commodore PET 4000.
    pub const PET40_NAME: &'static str = "Commodore PET 4000";
    /// Canonical display name for the Commodore Plus/4.
    pub const PLUS4_NAME: &'static str = "Commodore Plus4";
    /// Canonical display name for the Commodore 16.
    pub const C16_NAME: &'static str = "Commodore 16";
    /// Canonical display name for the Commodore 1541 disk drive.
    pub const C1541_NAME: &'static str = "Commodore 1541";
    /// Canonical display name for the Commodore 1571 disk drive.
    pub const C1571_NAME: &'static str = "Commodore 1571";
    /// Canonical display name for the Commodore 1581 disk drive.
    pub const C1581_NAME: &'static str = "Commodore 1581";

    /// Parses `s` into a [`TargetSystem`].
    #[must_use]
    pub fn new(s: impl AsRef<str>) -> Self {
        match s.as_ref().parse() {
            Ok(sys) => sys,
            Err(infallible) => match infallible {},
        }
    }

    /// Returns the canonical display name for this system.
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            TargetSystem::C64 => Self::C64_NAME,
            TargetSystem::C128 => Self::C128_NAME,
            TargetSystem::Vic20 => Self::VIC20_NAME,
            TargetSystem::Pet20 => Self::PET20_NAME,
            TargetSystem::Pet40 => Self::PET40_NAME,
            TargetSystem::Plus4 => Self::PLUS4_NAME,
            TargetSystem::C16 => Self::C16_NAME,
            TargetSystem::C1541 => Self::C1541_NAME,
            TargetSystem::C1571 => Self::C1571_NAME,
            TargetSystem::C1581 => Self::C1581_NAME,
            TargetSystem::Custom(s) => s,
        }
    }

    /// Consumes the enum and returns its display name as an owned `String`.
    #[must_use]
    pub fn into_inner(self) -> String {
        self.as_str().to_string()
    }

    /// Returns `true` if this system is a Commodore 64.
    #[must_use]
    pub fn is_c64(&self) -> bool {
        TargetMachine::from(self).is_c64()
    }

    /// Returns the default user RAM start address for this system.
    #[must_use]
    pub fn ram_start(&self) -> u16 {
        TargetMachine::from(self).ram_start()
    }

    /// Returns the default BASIC program start address for this system.
    #[must_use]
    pub fn default_basic_start(&self) -> u16 {
        TargetMachine::from(self).default_basic_start()
    }

    /// Returns the default screen RAM address range if this system defines one.
    #[must_use]
    pub fn screen_ram(&self) -> Option<RangeInclusive<u16>> {
        TargetMachine::from(self).screen_ram()
    }

    /// Returns the default hardware [`IrqVector`] for this target system, if defined.
    #[must_use]
    pub fn default_irq(&self) -> Option<IrqVector> {
        TargetMachine::from(self).default_irq()
    }

    /// Returns the upper scan boundary addresses for output range detection on this system.
    #[must_use]
    pub fn memory_boundaries(&self) -> &'static [usize] {
        TargetMachine::from(self).memory_boundaries()
    }

    /// Returns the hardware I/O address range if this system defines one.
    #[must_use]
    pub fn io_range(&self) -> Option<RangeInclusive<u16>> {
        TargetMachine::from(self).io_range()
    }

    /// Returns `true` if `addr` is in the hardware I/O address range for this system.
    #[must_use]
    pub fn is_in_io(&self, addr: u16) -> bool {
        TargetMachine::from(self).is_in_io(addr)
    }

    /// Returns `true` if `addr` is in the BASIC ROM address range for this system.
    #[must_use]
    pub fn is_in_basic_rom(&self, addr: u16) -> bool {
        TargetMachine::from(self).is_in_basic_rom(addr)
    }

    /// Returns `true` if `addr` is in the Kernal ROM address range for this system.
    #[must_use]
    pub fn is_in_kernal_rom(&self, addr: u16) -> bool {
        TargetMachine::from(self).is_in_kernal_rom(addr)
    }

    /// Returns `true` if `addr` is the main BASIC interpreter entry point for this system.
    #[must_use]
    pub fn is_basic_exec_entry(&self, addr: u16) -> bool {
        TargetMachine::from(self).is_basic_exec_entry(addr)
    }

    /// Returns `true` if this system uses tokenized Commodore BASIC lines.
    #[must_use]
    pub fn is_commodore_basic(&self) -> bool {
        TargetMachine::from(self).is_commodore_basic()
    }

    /// Returns the upper RAM limit (`$FFEF`) below the hardware vectors (`$FFF8..=$FFFF`).
    #[must_use]
    pub fn ram_ceiling(&self) -> u16 {
        TargetMachine::from(self).ram_ceiling()
    }

    /// Parses a string slice into a standard [`TargetSystem`] variant without heap allocation.
    ///
    /// Returns `None` if `s` does not match a known machine alias.
    #[must_use]
    pub fn parse_standard(s: &str) -> Option<Self> {
        let trimmed = s.trim();
        if trimmed.eq_ignore_ascii_case("c64")
            || trimmed.eq_ignore_ascii_case("commodore 64")
            || trimmed.eq_ignore_ascii_case("commodore64")
            || trimmed.eq_ignore_ascii_case("commodore_64")
            || trimmed.eq_ignore_ascii_case("c-64")
        {
            return Some(TargetSystem::C64);
        }
        if trimmed.eq_ignore_ascii_case("c128")
            || trimmed.eq_ignore_ascii_case("commodore 128")
            || trimmed.eq_ignore_ascii_case("commodore128")
            || trimmed.eq_ignore_ascii_case("commodore_128")
            || trimmed.eq_ignore_ascii_case("c-128")
        {
            return Some(TargetSystem::C128);
        }
        if trimmed.eq_ignore_ascii_case("vic20")
            || trimmed.eq_ignore_ascii_case("vic 20")
            || trimmed.eq_ignore_ascii_case("vic-20")
            || trimmed.eq_ignore_ascii_case("commodore vic-20")
            || trimmed.eq_ignore_ascii_case("commodorevic20")
            || trimmed.eq_ignore_ascii_case("vc20")
        {
            return Some(TargetSystem::Vic20);
        }
        if trimmed.eq_ignore_ascii_case("pet20")
            || trimmed.eq_ignore_ascii_case("pet2001")
            || trimmed.eq_ignore_ascii_case("pet 2001")
            || trimmed.eq_ignore_ascii_case("commodore pet 2001")
            || trimmed.eq_ignore_ascii_case("commodorepet20")
            || trimmed.eq_ignore_ascii_case("pet 2.0")
            || trimmed.eq_ignore_ascii_case("commodore pet 2.0")
        {
            return Some(TargetSystem::Pet20);
        }
        if trimmed.eq_ignore_ascii_case("pet40")
            || trimmed.eq_ignore_ascii_case("pet4000")
            || trimmed.eq_ignore_ascii_case("pet 4000")
            || trimmed.eq_ignore_ascii_case("commodore pet 4000")
            || trimmed.eq_ignore_ascii_case("commodorepet40")
            || trimmed.eq_ignore_ascii_case("pet 4.0")
            || trimmed.eq_ignore_ascii_case("commodore pet 4.0")
            || trimmed.eq_ignore_ascii_case("pet")
            || trimmed.eq_ignore_ascii_case("commodore pet")
            || trimmed.eq_ignore_ascii_case("pet80")
            || trimmed.eq_ignore_ascii_case("pet8000")
            || trimmed.eq_ignore_ascii_case("pet 8000")
            || trimmed.eq_ignore_ascii_case("commodore pet 8000")
            || trimmed.eq_ignore_ascii_case("pet 8.0")
            || trimmed.eq_ignore_ascii_case("commodore pet 8.0")
        {
            return Some(TargetSystem::Pet40);
        }
        if trimmed.eq_ignore_ascii_case("plus4")
            || trimmed.eq_ignore_ascii_case("plus 4")
            || trimmed.eq_ignore_ascii_case("plus-4")
            || trimmed.eq_ignore_ascii_case("plus/4")
            || trimmed.eq_ignore_ascii_case("commodore plus4")
            || trimmed.eq_ignore_ascii_case("commodoreplus4")
        {
            return Some(TargetSystem::Plus4);
        }
        if trimmed.eq_ignore_ascii_case("c16")
            || trimmed.eq_ignore_ascii_case("c-16")
            || trimmed.eq_ignore_ascii_case("c 16")
            || trimmed.eq_ignore_ascii_case("commodore 16")
            || trimmed.eq_ignore_ascii_case("commodore16")
        {
            return Some(TargetSystem::C16);
        }
        if trimmed.eq_ignore_ascii_case("c1541")
            || trimmed.eq_ignore_ascii_case("1541")
            || trimmed.eq_ignore_ascii_case("commodore 1541")
            || trimmed.eq_ignore_ascii_case("commodore1541")
        {
            return Some(TargetSystem::C1541);
        }
        if trimmed.eq_ignore_ascii_case("c1571")
            || trimmed.eq_ignore_ascii_case("1571")
            || trimmed.eq_ignore_ascii_case("commodore 1571")
            || trimmed.eq_ignore_ascii_case("commodore1571")
        {
            return Some(TargetSystem::C1571);
        }
        if trimmed.eq_ignore_ascii_case("c1581")
            || trimmed.eq_ignore_ascii_case("1581")
            || trimmed.eq_ignore_ascii_case("commodore 1581")
            || trimmed.eq_ignore_ascii_case("commodore1581")
        {
            return Some(TargetSystem::C1581);
        }
        None
    }
}

impl Default for TargetSystem {
    fn default() -> Self {
        default_system()
    }
}

impl Display for TargetSystem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl AsRef<str> for TargetSystem {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl FromStr for TargetSystem {
    type Err = Infallible;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let trimmed = s.trim();
        if let Some(sys) = TargetSystem::parse_standard(trimmed) {
            Ok(sys)
        } else {
            Ok(TargetSystem::Custom(trimmed.into()))
        }
    }
}

impl Serialize for TargetSystem {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> serde::Deserialize<'de> for TargetSystem {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct TargetSystemVisitor;

        impl Visitor<'_> for TargetSystemVisitor {
            type Value = TargetSystem;

            fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                formatter.write_str("a valid target system identifier string")
            }

            fn visit_str<E>(self, v: &str) -> Result<Self::Value, E>
            where
                E: de::Error,
            {
                v.parse().map_err(de::Error::custom)
            }

            fn visit_string<E>(self, v: String) -> Result<Self::Value, E>
            where
                E: de::Error,
            {
                let trimmed = v.trim();
                if let Some(sys) = TargetSystem::parse_standard(trimmed) {
                    Ok(sys)
                } else if trimmed.len() == v.len() {
                    Ok(TargetSystem::Custom(v.into_boxed_str()))
                } else {
                    Ok(TargetSystem::Custom(trimmed.into()))
                }
            }
        }

        deserializer.deserialize_str(TargetSystemVisitor)
    }
}

impl PartialEq for TargetSystem {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (TargetSystem::Custom(a), TargetSystem::Custom(b)) => {
                if let (Some(sys_a), Some(sys_b)) =
                    (Self::parse_standard(a), Self::parse_standard(b))
                {
                    sys_a == sys_b
                } else if Self::parse_standard(a).is_some() || Self::parse_standard(b).is_some() {
                    false
                } else {
                    a.eq_ignore_ascii_case(b)
                }
            }
            (TargetSystem::Custom(a), std_sys) | (std_sys, TargetSystem::Custom(a)) => {
                if let Some(parsed) = Self::parse_standard(a) {
                    &parsed == std_sys
                } else {
                    false
                }
            }
            (a, b) => mem::discriminant(a) == mem::discriminant(b),
        }
    }
}

impl Hash for TargetSystem {
    fn hash<H: Hasher>(&self, state: &mut H) {
        match self {
            TargetSystem::Custom(s) => {
                if let Some(std_sys) = Self::parse_standard(s) {
                    std_sys.hash(state);
                } else {
                    for byte in s.bytes() {
                        byte.to_ascii_lowercase().hash(state);
                    }
                }
            }
            std_sys => {
                mem::discriminant(std_sys).hash(state);
            }
        }
    }
}

impl PartialEq<str> for TargetSystem {
    fn eq(&self, other: &str) -> bool {
        let trimmed = other.trim();
        if let Some(other_sys) = TargetSystem::parse_standard(trimmed) {
            self == &other_sys
        } else if let TargetSystem::Custom(s) = self {
            s.as_ref().eq_ignore_ascii_case(trimmed)
        } else {
            false
        }
    }
}

impl PartialEq<TargetSystem> for str {
    fn eq(&self, other: &TargetSystem) -> bool {
        other == self
    }
}

impl PartialEq<TargetSystem> for &str {
    fn eq(&self, other: &TargetSystem) -> bool {
        other == *self
    }
}

impl PartialEq<TargetSystem> for String {
    fn eq(&self, other: &TargetSystem) -> bool {
        other == self.as_str()
    }
}

impl PartialEq<&str> for TargetSystem {
    fn eq(&self, other: &&str) -> bool {
        self == *other
    }
}

impl PartialEq<String> for TargetSystem {
    fn eq(&self, other: &String) -> bool {
        self == other.as_str()
    }
}

impl From<&str> for TargetSystem {
    fn from(s: &str) -> Self {
        TargetSystem::new(s)
    }
}

impl From<String> for TargetSystem {
    fn from(s: String) -> Self {
        TargetSystem::new(&s)
    }
}

impl From<&String> for TargetSystem {
    fn from(s: &String) -> Self {
        TargetSystem::new(s)
    }
}

impl From<&TargetSystem> for TargetMachine {
    fn from(system: &TargetSystem) -> Self {
        match system {
            TargetSystem::C64 => Self::C64,
            TargetSystem::C128 => Self::C128,
            TargetSystem::Vic20 => Self::Vic20,
            TargetSystem::Pet20 => Self::Pet20,
            TargetSystem::Pet40 => Self::Pet40,
            TargetSystem::Plus4 => Self::Plus4,
            TargetSystem::C16 => Self::C16,
            TargetSystem::C1541 => Self::C1541,
            TargetSystem::C1571 => Self::C1571,
            TargetSystem::C1581 => Self::C1581,
            // Intentionally map every `Custom(_)` (even `"Commodore 64"`) to
            // `TargetMachine::Custom` so `is_c64() == false` semantics hold in the unpacker.
            TargetSystem::Custom(_) => Self::Custom,
        }
    }
}

impl From<TargetSystem> for TargetMachine {
    fn from(system: TargetSystem) -> Self {
        Self::from(&system)
    }
}

/// Returns the default target system ([`TargetSystem::C64`]).
#[must_use]
pub fn default_system() -> TargetSystem {
    TargetSystem::C64
}

// =============================================================================
// Addr newtype
// =============================================================================

/// A 16-bit address in the 6502 address space.
///
/// This type wraps a `u16` to separate memory addresses from lengths, byte values,
/// and array indices. It serializes as a plain JSON integer to remain compatible
/// with existing project files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Addr(pub u16);

impl Serialize for Addr {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_u16(self.0)
    }
}

impl<'de> Deserialize<'de> for Addr {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct AddrVisitor;

        impl Visitor<'_> for AddrVisitor {
            type Value = Addr;

            fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                formatter.write_str("a 16-bit address as integer or string")
            }

            fn visit_u64<E>(self, v: u64) -> Result<Self::Value, E>
            where
                E: de::Error,
            {
                u16::try_from(v).map(Addr).map_err(de::Error::custom)
            }

            fn visit_i64<E>(self, v: i64) -> Result<Self::Value, E>
            where
                E: de::Error,
            {
                u16::try_from(v).map(Addr).map_err(de::Error::custom)
            }

            fn visit_str<E>(self, v: &str) -> Result<Self::Value, E>
            where
                E: de::Error,
            {
                let v_trimmed = v.trim();
                if let Some(hex) = v_trimmed.strip_prefix('$') {
                    u16::from_str_radix(hex, 16)
                        .map(Addr)
                        .map_err(de::Error::custom)
                } else if let Some(hex) = v_trimmed
                    .strip_prefix("0x")
                    .or_else(|| v_trimmed.strip_prefix("0X"))
                {
                    u16::from_str_radix(hex, 16)
                        .map(Addr)
                        .map_err(de::Error::custom)
                } else {
                    v_trimmed
                        .parse::<u16>()
                        .map(Addr)
                        .map_err(de::Error::custom)
                }
            }
        }

        deserializer.deserialize_any(AddrVisitor)
    }
}

impl Addr {
    /// Creates an [`Addr`] from a raw `u16` value.
    #[must_use]
    pub const fn new(raw: u16) -> Self {
        Self(raw)
    }

    /// Returns the inner `u16` value.
    #[must_use]
    pub const fn raw(self) -> u16 {
        self.0
    }

    /// Adds `rhs` with 16-bit wrapping arithmetic.
    #[must_use]
    pub const fn wrapping_add(self, rhs: u16) -> Self {
        Self(self.0.wrapping_add(rhs))
    }

    /// Subtracts `rhs` with 16-bit wrapping arithmetic.
    #[must_use]
    pub const fn wrapping_sub(self, rhs: u16) -> Self {
        Self(self.0.wrapping_sub(rhs))
    }

    /// Returns the wrapping byte offset from `origin` to `self`.
    #[must_use]
    pub const fn offset_from(self, origin: Addr) -> usize {
        self.0.wrapping_sub(origin.0) as usize
    }

    /// Adds `rhs` and saturates at `$FFFF`.
    #[must_use]
    pub const fn saturating_add(self, rhs: u16) -> Self {
        Self(self.0.saturating_add(rhs))
    }

    /// Subtracts `rhs` and saturates at `$0000`.
    #[must_use]
    pub const fn saturating_sub(self, rhs: u16) -> Self {
        Self(self.0.saturating_sub(rhs))
    }

    /// Address `$0000` constant.
    pub const ZERO: Addr = Addr(0);
}

impl Default for Addr {
    fn default() -> Self {
        Self::ZERO
    }
}

impl Display for Addr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "${:04X}", self.0)
    }
}

impl UpperHex for Addr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        UpperHex::fmt(&self.0, f)
    }
}

impl LowerHex for Addr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        LowerHex::fmt(&self.0, f)
    }
}

// ---- Conversions ----

impl From<u16> for Addr {
    fn from(val: u16) -> Self {
        Self(val)
    }
}

impl From<Addr> for u16 {
    fn from(addr: Addr) -> u16 {
        addr.0
    }
}

impl From<Addr> for usize {
    fn from(addr: Addr) -> usize {
        addr.0 as usize
    }
}

impl From<Addr> for i32 {
    fn from(addr: Addr) -> i32 {
        i32::from(addr.0)
    }
}

/// Allows `BTreeMap<Addr, T>` to be queried with `&u16` keys.
impl Borrow<u16> for Addr {
    fn borrow(&self) -> &u16 {
        &self.0
    }
}

// ---- Comparison with u16 ----

impl PartialEq<u16> for Addr {
    fn eq(&self, other: &u16) -> bool {
        self.0 == *other
    }
}

impl PartialOrd<u16> for Addr {
    fn partial_cmp(&self, other: &u16) -> Option<Ordering> {
        Some(self.0.cmp(other))
    }
}

// ---- Arithmetic operators ----

impl Add<u16> for Addr {
    type Output = Addr;
    fn add(self, rhs: u16) -> Self {
        Self(self.0.wrapping_add(rhs))
    }
}

impl Sub<u16> for Addr {
    type Output = Addr;
    fn sub(self, rhs: u16) -> Self {
        Self(self.0.wrapping_sub(rhs))
    }
}

impl Sub<Addr> for Addr {
    type Output = u16;
    fn sub(self, rhs: Addr) -> u16 {
        self.0.wrapping_sub(rhs.0)
    }
}

impl BitAnd<u16> for Addr {
    type Output = u16;
    fn bitand(self, rhs: u16) -> u16 {
        self.0 & rhs
    }
}

impl Shr<u16> for Addr {
    type Output = u16;
    fn shr(self, rhs: u16) -> u16 {
        self.0 >> rhs
    }
}

/// Character encoding mode for the hex dump view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum HexdumpViewMode {
    /// Commodore screencode with shifted (lowercase and uppercase) character set.
    #[default]
    ScreencodeShifted,
    /// Commodore screencode with unshifted (uppercase and graphics) character set.
    ScreencodeUnshifted,
    /// PETSCII with shifted (lowercase and uppercase) character set.
    PETSCIIShifted,
    /// PETSCII with unshifted (uppercase and graphics) character set.
    PETSCIIUnshifted,
}

/// Target 6502 assembler syntax.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[non_exhaustive]
pub enum Assembler {
    /// 64tass turbo macro assembler syntax.
    #[default]
    Tass64,
    /// ACME cross-assembler syntax.
    Acme,
    /// cc65 (`ca65`) macro assembler syntax.
    Ca65,
    /// `KickAssembler` syntax.
    Kick,
}

impl Display for Assembler {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Assembler::Tass64 => write!(f, "64tass"),
            Assembler::Acme => write!(f, "ACME"),
            Assembler::Ca65 => write!(f, "ca65"),
            Assembler::Kick => write!(f, "KickAssembler"),
        }
    }
}

impl Assembler {
    /// Returns a static slice of all supported [`Assembler`] variants.
    #[must_use]
    pub fn all() -> &'static [Assembler] {
        &[
            Assembler::Tass64,
            Assembler::Acme,
            Assembler::Ca65,
            Assembler::Kick,
        ]
    }
}

/// Interpretation mode for a range of bytes in memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum BlockType {
    /// Executable 6502 machine instructions.
    Code,
    /// Raw 8-bit data bytes (`.byte`).
    DataByte,
    /// Little-endian 16-bit data words (`.word`).
    DataWord,
    /// Little-endian 16-bit pointers that resolve to symbolic labels.
    Address,
    /// PETSCII text strings.
    #[serde(alias = "Text")]
    PetsciiText,
    /// Commodore screen-code text strings.
    #[serde(alias = "Screencode")]
    ScreencodeText,
    /// Split address table where low bytes precede high bytes.
    #[serde(alias = "LoHi")]
    LoHiAddress,
    /// Split address table where high bytes precede low bytes.
    #[serde(alias = "HiLo")]
    HiLoAddress,
    /// Split 16-bit word table where low bytes precede high bytes.
    LoHiWord,
    /// Split 16-bit word table where high bytes precede low bytes.
    HiLoWord,
    /// Binary data included from an external file.
    ExternalFile,
    /// Unclassified bytes.
    Undefined,
}

impl Display for BlockType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BlockType::Code => write!(f, "Code"),
            BlockType::DataByte => write!(f, "Byte"),
            BlockType::DataWord => write!(f, "Word"),
            BlockType::Address => write!(f, "Address"),
            BlockType::PetsciiText => write!(f, "PETSCII Text"),
            BlockType::ScreencodeText => write!(f, "Screencode Text"),
            BlockType::LoHiAddress => write!(f, "Lo/Hi Address"),
            BlockType::HiLoAddress => write!(f, "Hi/Lo Address"),
            BlockType::LoHiWord => write!(f, "Lo/Hi Word"),
            BlockType::HiLoWord => write!(f, "Hi/Lo Word"),
            BlockType::ExternalFile => write!(f, "External File"),
            BlockType::Undefined => write!(f, "Undefined"),
        }
    }
}

impl BlockType {
    /// Returns `true` if `filter` matches this [`BlockType`] name or `snake_case` identifier.
    ///
    /// This comparison ignores ASCII case and surrounding whitespace.
    #[must_use]
    pub fn matches_filter(self, filter: &str) -> bool {
        let f = filter.trim();
        let aliases: &[&str] = match self {
            BlockType::Code => &["Code"],
            BlockType::DataByte => &["Byte", "DataByte", "data_byte"],
            BlockType::DataWord => &["Word", "DataWord", "data_word"],
            BlockType::Address => &["Address"],
            BlockType::PetsciiText => &["PETSCII Text", "PETSCII", "PetsciiText", "petscii_text"],
            BlockType::ScreencodeText => &[
                "Screencode Text",
                "Screencode",
                "ScreencodeText",
                "screencode_text",
            ],
            BlockType::LoHiAddress => &["Lo/Hi Address", "LoHiAddress", "lo_hi_address", "LoHi"],
            BlockType::HiLoAddress => &["Hi/Lo Address", "HiLoAddress", "hi_lo_address", "HiLo"],
            BlockType::LoHiWord => &["Lo/Hi Word", "LoHiWord", "lo_hi_word"],
            BlockType::HiLoWord => &["Hi/Lo Word", "HiLoWord", "hi_lo_word"],
            BlockType::ExternalFile => &["External File", "ExternalFile", "external_file"],
            BlockType::Undefined => &["Undefined"],
        };
        aliases.iter().any(|alias| alias.eq_ignore_ascii_case(f))
    }
}

/// Origin classification of a symbol label.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum LabelKind {
    /// Label created or renamed by the user.
    User,
    /// Label generated by the code analyzer.
    Auto,
    /// Built-in hardware or ROM label for the target system.
    #[serde(alias = "Platform")]
    System,
}

/// Semantic category of a label based on how instructions reference the address.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum LabelType {
    /// Zero-page indexed memory field (`zpf_`).
    ZeroPageField = 0,
    /// Absolute indexed memory field (`f_`).
    Field = 1,
    /// Zero-page scalar memory address (`zpa_`).
    ZeroPageAbsoluteAddress = 2,
    /// Absolute scalar memory address (`a_`).
    AbsoluteAddress = 3,
    /// 16-bit indirect pointer in main memory (`p_`).
    Pointer = 4,
    /// 16-bit indirect pointer in zero page (`zpp_`).
    ZeroPagePointer = 5,
    /// Relative conditional branch target (`b_`).
    Branch = 6,
    /// Unconditional `JMP` target (`j_`).
    Jump = 7,
    /// Subroutine `JSR` target (`s_`).
    Subroutine = 8,
    /// Jump target outside the loaded binary range (`e_`).
    ExternalJump = 9,
    /// Predefined platform label (`L_`).
    Predefined = 10,
    /// Global user-defined label (`L_`).
    UserDefined = 11,
    /// Scoped local user-defined label (`L_`).
    LocalUserDefined = 12,
    /// Target of a branch, `JMP`, or `JSR` whose first instruction is `RTS` or `RTI` (`r_`).
    Return = 13,
}

impl LabelType {
    /// Returns the short prefix string for auto-generated label names of this type.
    #[must_use]
    pub fn prefix(&self) -> &'static str {
        match self {
            LabelType::ZeroPageField => "zpf_",
            LabelType::Field => "f_",
            LabelType::ZeroPageAbsoluteAddress => "zpa_",
            LabelType::AbsoluteAddress => "a_",
            LabelType::Pointer => "p_",
            LabelType::ZeroPagePointer => "zpp_",
            LabelType::ExternalJump => "e_",
            LabelType::Jump => "j_",
            LabelType::Subroutine => "s_",
            LabelType::Branch => "b_",
            LabelType::Return => "r_",
            LabelType::Predefined => "L_",
            LabelType::UserDefined => "L_",
            LabelType::LocalUserDefined => "L_",
        }
    }

    /// Formats a default label name for `addr` and this [`LabelType`].
    ///
    /// For zero-page addresses (`$00..=$FF`), [`LabelType::ExternalJump`],
    /// [`LabelType::AbsoluteAddress`], [`LabelType::Field`], and [`LabelType::Pointer`]
    /// use 4 hex digits, while other zero-page types use 2 hex digits.
    /// Addresses above `$00FF` always use 4 hex digits.
    #[must_use]
    pub fn format_label(&self, addr: u16) -> String {
        let prefix = self.prefix();

        if addr <= 0xFF {
            // Zero page address
            match self {
                LabelType::ExternalJump
                | LabelType::AbsoluteAddress
                | LabelType::Field
                | LabelType::Pointer => {
                    // Force 4 digits for these types even in zero page
                    format!("{prefix}{addr:04X}")
                }
                _ => {
                    // Use 2 digits for zero page types
                    format!("{prefix}{addr:02X}")
                }
            }
        } else {
            // Non-zero page: always use 4 digits
            format!("{prefix}{addr:04X}")
        }
    }

    /// Normalizes zero-page vs. 16-bit memory [`LabelType`] variants to match `addr`'s address space.
    ///
    /// When an active [`SymbolicOffset`] redirects a reference across `$00FF` / `$0100` to `sym.base`,
    /// auto-generated labels at `sym.base` must match `sym.base`'s address width. Zero-page bases
    /// (`$0000..=$00FF`) use `zpf_`, `zpa_`, and `zpp_`, while 16-bit bases (`$0100..=$FFFF`) use `f_`, `a_`, and `p_`.
    /// Control-flow, predefined, and user-defined variants remain unchanged.
    ///
    /// Note: Static analysis calls this method **only** when a [`SymbolicOffset`] redirects a reference.
    /// Direct 3-byte instructions targeting zero-page addresses without an offset keep 16-bit prefixes (`a_00A0`).
    #[must_use]
    pub const fn normalize_for_address(self, addr: Addr) -> Self {
        if addr.0 > 0x00FF {
            match self {
                Self::ZeroPageField => Self::Field,
                Self::ZeroPageAbsoluteAddress => Self::AbsoluteAddress,
                Self::ZeroPagePointer => Self::Pointer,
                other => other,
            }
        } else {
            match self {
                Self::Field => Self::ZeroPageField,
                Self::AbsoluteAddress => Self::ZeroPageAbsoluteAddress,
                Self::Pointer => Self::ZeroPagePointer,
                other => other,
            }
        }
    }
}

/// Display format for an 8-bit immediate operand.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ImmediateFormat {
    /// Standard hexadecimal literal (for example, `#$FF`).
    Hex,
    /// Bitwise-inverted hexadecimal literal (for example, `#~$00`).
    InvertedHex,
    /// Unsigned decimal literal (for example, `#255`).
    Decimal,
    /// Signed negative decimal literal (for example, `#-1`).
    NegativeDecimal,
    /// Binary literal (for example, `#%11111111`).
    Binary,
    /// Bitwise-inverted binary literal (for example, `#~%00000000`).
    InvertedBinary,
    /// Low byte of a 16-bit target address (`#<label`).
    LowByte(Addr),
    /// High byte of a 16-bit target address (`#>label`).
    HighByte(Addr),
}

/// Numeric radix used when formatting the signed displacement in a [`SymbolicOffset`].
///
/// # Examples
///
/// ```
/// use regenerator2000_core::state::{
///     Addr, Location, OffsetParentheses, OffsetRadix, SymbolicOffset, SymbolicOffsetBase,
/// };
///
/// let base = SymbolicOffsetBase::Location(Location::external_base(Addr(0x0400)));
/// let dec = SymbolicOffset { base, offset: 40, radix: OffsetRadix::Decimal };
/// let hex = SymbolicOffset { base, offset: 0x28, radix: OffsetRadix::Hex };
/// assert_eq!(
///     dec.format_expression("SCREEN_RAM", OffsetParentheses::Bare),
///     "SCREEN_RAM + 40"
/// );
/// assert_eq!(
///     hex.format_expression("SCREEN_RAM", OffsetParentheses::Bare),
///     "SCREEN_RAM + $28"
/// );
/// assert_eq!(OffsetRadix::Decimal.as_str(), "decimal");
/// assert_eq!(OffsetRadix::Hex.as_str(), "hex");
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum OffsetRadix {
    /// Formats displacement in base-10 (for example, `label + 1`, `label - 1`, `label + 40`).
    #[default]
    Decimal,
    /// Formats displacement in lowercase base-16 with `$` prefix (for example, `label + $28`).
    Hex,
}

impl OffsetRadix {
    /// Returns the lowercase identifier (`"decimal"` or `"hex"`) used in structured JSON output.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Decimal => "decimal",
            Self::Hex => "hex",
        }
    }
}

impl Display for OffsetRadix {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Controls whether a non-zero [`SymbolicOffset`] expression wraps in outer parentheses.
///
/// Unary byte-extraction operators (`#<`, `#>`, `<`, `>`) require
/// [`OffsetParentheses::Parenthesized`] (`#<(sub_C100 - 1)`) so binary `+`/`-` bind before `<`/`>`,
/// whereas direct memory and `.word` operands use [`OffsetParentheses::Bare`] (`sub_C100 - 1`) to
/// avoid triggering 6502 indirect addressing syntax.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum OffsetParentheses {
    /// Emit bare `base + N` or `base - N` without outer parentheses.
    #[default]
    Bare,
    /// Wrap non-zero offsets in outer parentheses (`(base + N)` or `(base - N)`).
    Parenthesized,
}

/// Represents an instruction operand, 16-bit `.word` slot, or split-table pair targeting a 6502 [`Addr`].
///
/// Returned by [`AppState::effective_targets_with_pair_in_range`](super::AppState::effective_targets_with_pair_in_range).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OperandTargetSite {
    /// Canonical reference site location (instruction start, `.word` location, or first-half split-table byte).
    pub site_location: Location,
    /// Canonical reference site address (instruction start, `.word` address, or first-half split-table byte).
    pub site_addr: Addr,
    /// Raw un-offset effective target address decoded from the operand or table entry.
    pub raw_target: Addr,
    /// `true` when `site_addr` is a 2-byte zero-page instruction whose base must fit `$00..=$FF`.
    pub is_zero_page_mode: bool,
    /// Paired second-half byte location when `site_location` belongs to a [`BlockType::LoHiAddress`] or [`BlockType::HiLoAddress`] table.
    pub second_pair_location: Option<Location>,
    /// Paired second-half byte address when `site_addr` belongs to a [`BlockType::LoHiAddress`] or [`BlockType::HiLoAddress`] table.
    pub second_pair_addr: Option<Addr>,
}

/// Selectable jump destination produced by [`AppState::resolve_disassembly_jump_targets`](super::AppState::resolve_disassembly_jump_targets).
///
/// Represents one unique destination referenced by an instruction operand or external equate.
/// Also covers `.word` pointers and split [`BlockType::LoHiAddress`] / [`BlockType::HiLoAddress`] pairs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OperandJumpTarget {
    /// Final 6502 destination address.
    ///
    /// Points to `sym.base` instead of the raw stored address when a Tier 1 or Tier 2
    /// [`SymbolicOffset`] applies (for example, `handler` rather than `handler - 1`).
    pub target_address: Addr,
    /// Resolved destination [`Location`], if unambiguous (`None` when unresolved or ambiguous).
    pub target_location: Option<Location>,
    /// Verbatim operand expression shown on the source disassembly line
    /// (for example, `"<(state_0_border_red - 1)"`, `"idle"`, or `"$0835"`).
    pub operand_expr: String,
    /// Single-line preview of the code, data directive, equate, or `(out of range)` label at
    /// [`Self::target_address`], or `None` when an in-range line has no mnemonic or label.
    pub target_preview: Option<String>,
}

impl OperandJumpTarget {
    /// Creates an [`OperandJumpTarget`] for a resolved `target_address`, its shown
    /// `operand_expr`, and an optional single-line `target_preview`.
    #[must_use]
    pub fn new(
        target_address: Addr,
        operand_expr: impl Into<String>,
        target_preview: Option<String>,
    ) -> Self {
        Self {
            target_address,
            target_location: None,
            operand_expr: operand_expr.into(),
            target_preview,
        }
    }

    /// Attaches a resolved [`Location`] to this [`OperandJumpTarget`].
    #[must_use]
    pub fn with_location(mut self, location: Option<Location>) -> Self {
        self.target_location = location;
        self
    }
}

/// Canonical base anchor for a [`SymbolicOffset`] expression (`base +/- offset`).
// TODO(project-v3): When `.regen2000proj` moves past v2, serialize `Location::PreLabel(RegionId)`
// directly inside `SymbolicOffsetBase::Location` and remove the separate `PreLabel` variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum SymbolicOffsetBase {
    /// Standard internal byte offset, scoped external address, or in-memory `PreLabel`.
    Location(Location),
    /// Physical storage `PreLabel` of an [`AddressRegion`](super::AddressRegion) (`physical_addr(file_start)`).
    PreLabel(RegionId),
}

impl SymbolicOffsetBase {
    /// Constructs a [`SymbolicOffsetBase`] from `location`, keeping [`Location::PreLabel`] as
    /// [`SymbolicOffsetBase::PreLabel`] for `.regen2000proj` v2 serialization compatibility.
    #[must_use]
    pub const fn from_location(location: Location) -> Self {
        match location {
            Location::PreLabel(rid) => Self::PreLabel(rid),
            other => Self::Location(other),
        }
    }

    /// Converts this base anchor into its unified [`Location`].
    #[must_use]
    pub const fn to_location(self) -> Location {
        match self {
            Self::Location(loc) => loc,
            Self::PreLabel(rid) => Location::PreLabel(rid),
        }
    }
}

/// Relational binding that formats an effective 16-bit MOS 6502 address as `base_symbol +/- offset`.
///
/// Regenerator 2000 attaches [`SymbolicOffset`] records across two complementary tiers in
/// [`AddressEntry`](super::AddressEntry):
///
/// - **Tier 1 (`operand_offset`)**: Binds one instruction or table site (such as `LDA table - 1,X`
///   or `.byte <(sub_C100 - 1)`). Labels at `base - 1` stay unchanged.
/// - **Tier 2 (`address_offset`)**: Binds a target address globally across the binary (such as
///   `zp_ptr + 1` at `$00FC`). Routes incoming cross-references to `base` and suppresses orphan equates.
///
/// # Invariants
///
/// - **Non-wrapping 16-bit equality**: `i32::from(base_addr.0) + i32::from(offset)` must equal
///   `i32::from(effective_address.0)` within `0x0000..=0xFFFF` (wrapping across `$FFFF` / `$0000`
///   is rejected).
/// - **Non-zero displacement**: `offset` is always non-zero (`offset == 0` normalizes to `None`).
///
/// # Examples
///
/// ```
/// use regenerator2000_core::state::{
///     Addr, AddressMap, Location, OffsetParentheses, OffsetRadix, SymbolicOffset,
///     SymbolicOffsetBase,
/// };
///
/// let map = AddressMap::new(Addr(0x0800));
///
/// // 16-bit zero-page pointer high byte ($00FC -> zp_ptr + 1)
/// let zp_hi = SymbolicOffset::from_base_and_effective(
///     SymbolicOffsetBase::Location(Location::external_base(Addr(0x00FB))),
///     Addr(0x00FC),
///     OffsetRadix::Decimal,
///     &map,
/// )
/// .expect("valid symbolic offset expression");
/// assert!(zp_hi.matches_target(Addr(0x00FC), &map));
/// assert_eq!(
///     zp_hi.format_expression("zp_ptr", OffsetParentheses::Bare),
///     "zp_ptr + 1"
/// );
///
/// // RTS dispatch vector ($C0FF -> (sub_C100 - 1) inside #< / #> or < / > byte extractors)
/// let rts_vec = SymbolicOffset::from_base_and_effective(
///     SymbolicOffsetBase::Location(Location::external_base(Addr(0xC100))),
///     Addr(0xC0FF),
///     OffsetRadix::Decimal,
///     &map,
/// )
/// .expect("valid symbolic offset expression");
/// assert_eq!(rts_vec.effective_address(&map), Some(Addr(0xC0FF)));
/// assert_eq!(
///     rts_vec.format_expression("sub_C100", OffsetParentheses::Parenthesized),
///     "(sub_C100 - 1)"
/// );
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SymbolicOffset {
    /// Canonical base location or region `PreLabel` whose symbol anchors the expression.
    pub base: SymbolicOffsetBase,
    /// Non-zero signed byte displacement (`effective_address - base_addr`).
    pub offset: i16,
    /// Display radix (`Decimal` or `Hex`) used when formatting [`Self::offset`].
    #[serde(default)]
    pub radix: OffsetRadix,
}

impl SymbolicOffset {
    /// Resolves the 16-bit 6502 address of [`Self::base`] against `map`, returning `None` if
    /// the base sits in a [`RegionKind::NonAddressable`](super::RegionKind::NonAddressable) region,
    /// references a missing or unsupported `PreLabel`, or wraps past `$FFFF`.
    #[must_use]
    pub fn base_addr(self, map: &AddressMap) -> Option<Addr> {
        map.location_to_addr(self.base.to_location())
    }

    /// Computes the effective 16-bit address `base_addr + offset` if `base_addr` resolves and the
    /// non-wrapping sum lies within `0x0000..=0xFFFF`.
    #[must_use]
    pub fn effective_address(self, map: &AddressMap) -> Option<Addr> {
        let base = self.base_addr(map)?;
        let sum = i32::from(base.0) + i32::from(self.offset);
        if (0..=0xFFFF).contains(&sum) {
            Some(Addr(sum as u16))
        } else {
            None
        }
    }

    /// Returns `true` if `self.offset != 0` and `base_addr + offset == raw_target` (non-wrapping 16-bit).
    #[must_use]
    pub fn matches_target(self, raw_target: Addr, map: &AddressMap) -> bool {
        if self.offset == 0 {
            return false;
        }
        matches!(self.effective_address(map), Some(addr) if addr.0 == raw_target.0)
    }

    /// Constructs a [`SymbolicOffset`] from `base` and `effective`, returning `None` if
    /// `base` has no 16-bit address, `base_addr == effective` (`offset == 0`), or
    /// `effective - base_addr` overflows `i16`.
    #[must_use]
    pub fn from_base_and_effective(
        base: SymbolicOffsetBase,
        effective: Addr,
        radix: OffsetRadix,
        map: &AddressMap,
    ) -> Option<Self> {
        let probe = Self {
            base,
            offset: 1,
            radix,
        };
        let base_addr = probe.base_addr(map)?;
        let diff = i32::from(effective.0) - i32::from(base_addr.0);
        if diff == 0 {
            return None;
        }
        let offset = i16::try_from(diff).ok()?;
        Some(Self {
            base,
            offset,
            radix,
        })
    }

    /// Formats the signed displacement suffix (for example, `" + 1"`, `" - 1"`, `" + $28"`).
    #[must_use]
    pub fn format_displacement(self) -> String {
        let sign = if self.offset >= 0 { "+" } else { "-" };
        // Use `unsigned_abs()` so `i16::MIN` (`-32768` / `-$8000`) formats without signed negation overflow.
        let mag = self.offset.unsigned_abs();
        match self.radix {
            OffsetRadix::Decimal => format!(" {sign} {mag}"),
            OffsetRadix::Hex => format!(" {sign} ${mag:x}"),
        }
    }

    /// Formats the complete symbolic expression around `base_name`.
    ///
    /// When `parens` is [`OffsetParentheses::Parenthesized`], wraps non-zero expressions in
    /// parentheses (`"(sub_C100 - 1)"`) because unary `<` and `>` byte extractors bind tighter
    /// than binary `+` and `-` across assemblers.
    #[must_use]
    pub fn format_expression(self, base_name: &str, parens: OffsetParentheses) -> String {
        if self.offset == 0 {
            return base_name.to_string();
        }
        let disp = self.format_displacement();
        match parens {
            OffsetParentheses::Parenthesized => format!("({base_name}{disp})"),
            OffsetParentheses::Bare => format!("{base_name}{disp}"),
        }
    }
}

/// Precomputed line indices for a control-flow arrow in the disassembly gutter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedArrow {
    /// Source line index in `AppState::disassembly`.
    pub start: usize,
    /// Destination line index in `AppState::disassembly`.
    pub end: usize,
    /// Target memory address of the branch or jump.
    pub target_addr: Option<Addr>,
    /// Target file byte offset in `raw_data`, when resolved to a specific internal offset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_offset: Option<usize>,
}

impl Rem<u16> for Addr {
    type Output = u16;
    fn rem(self, rhs: u16) -> u16 {
        self.0 % rhs
    }
}

/// Placement category for a disassembly comment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CommentKind {
    /// Inline comment rendered to the right of an instruction or data line.
    Side,
    /// Full-line comment block rendered above an instruction or data line.
    Line,
}

/// Classification of how a cross-reference accesses or targets an address.
///
/// The variant declaration order sets the secondary sort order in [`XRef`]:
/// `Read < Write < ReadModifyWrite < Call < Jump < Offset`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum XRefKind {
    /// Memory read access (`[R]`) such as `LDA`, `LDX`, `LDY`, `CMP`, or `BIT`.
    Read,
    /// Memory write access (`[W]`) such as `STA`, `STX`, `STY`, or `SAX`.
    Write,
    /// Read-modify-write access (`[R/W]`) such as `INC`, `DEC`, `ASL`, `LSR`, `ROL`, or `ROR`.
    ReadModifyWrite,
    /// Subroutine call (`[C]`) via `JSR`.
    Call,
    /// Unconditional or conditional jump (`[J]`) via `JMP` or a branch instruction.
    Jump,
    /// Symbolic address or byte-offset reference (`[O]`) such as `#<label`, `#>label`, or `.word label`.
    Offset,
}

impl XRefKind {
    /// Returns the short bracketed badge string used in TUI dialogs and listings.
    ///
    /// # Examples
    /// ```
    /// use regenerator2000_core::state::XRefKind;
    /// assert_eq!(XRefKind::Read.badge(), "[R]");
    /// assert_eq!(XRefKind::ReadModifyWrite.badge(), "[R/W]");
    /// ```
    #[must_use]
    pub const fn badge(self) -> &'static str {
        match self {
            Self::Read => "[R]",
            Self::Write => "[W]",
            Self::ReadModifyWrite => "[R/W]",
            Self::Call => "[C]",
            Self::Jump => "[J]",
            Self::Offset => "[O]",
        }
    }

    /// Returns the `snake_case` identifier used in structured MCP and JSON output.
    ///
    /// # Examples
    /// ```
    /// use regenerator2000_core::state::XRefKind;
    /// assert_eq!(XRefKind::Write.as_str(), "write");
    /// assert_eq!(XRefKind::ReadModifyWrite.as_str(), "read_modify_write");
    /// ```
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Write => "write",
            Self::ReadModifyWrite => "read_modify_write",
            Self::Call => "call",
            Self::Jump => "jump",
            Self::Offset => "offset",
        }
    }
}

impl Display for XRefKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.badge())
    }
}

/// A typed cross-reference edge from a source address (`from`) to a target location.
///
/// The derived [`Ord`] implementation sorts first by `from` in ascending order,
/// then by `from_offset` (keeping references from different overlays at identical runtime
/// `PC` distinct), and finally by [`XRefKind`] declaration order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct XRef {
    /// Display 16-bit address of the referencing instruction or data item.
    pub from: Addr,
    /// Exact byte offset in `raw_data` of the referencing site (`None` only for synthetic refs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_offset: Option<usize>,
    /// Access or control-flow category of this reference.
    pub kind: XRefKind,
}

impl XRef {
    /// Creates a typed cross-reference from `from` with category `kind` and no byte offset.
    ///
    /// # Examples
    /// ```
    /// use regenerator2000_core::state::{Addr, XRef, XRefKind};
    ///
    /// let xref = XRef::new(Addr(0xC000), XRefKind::Call);
    /// assert_eq!(xref.from, Addr(0xC000));
    /// assert_eq!(xref.from_offset, None);
    /// assert_eq!(xref.kind, XRefKind::Call);
    /// ```
    #[must_use]
    pub const fn new(from: Addr, kind: XRefKind) -> Self {
        Self {
            from,
            from_offset: None,
            kind,
        }
    }

    /// Creates a typed cross-reference anchored at exact file byte offset `from_offset`.
    ///
    /// # Examples
    /// ```
    /// use regenerator2000_core::state::{Addr, XRef, XRefKind};
    ///
    /// let xref = XRef::new_with_offset(Addr(0x0340), 0x100B, XRefKind::Call);
    /// assert_eq!(xref.from, Addr(0x0340));
    /// assert_eq!(xref.from_offset, Some(0x100B));
    /// assert_eq!(xref.kind, XRefKind::Call);
    /// ```
    #[must_use]
    pub const fn new_with_offset(from: Addr, from_offset: usize, kind: XRefKind) -> Self {
        Self {
            from,
            from_offset: Some(from_offset),
            kind,
        }
    }
}

// =============================================================================
// Enum Support Types
// =============================================================================

/// Runtime mapping from 16-bit numeric constants to symbolic enum variant names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnumDefinition {
    /// Identifier of the enum type.
    pub name: String,
    /// Optional human-readable description of the enum.
    pub description: Option<String>,
    /// Map from numeric constant value to variant name.
    pub variants: BTreeMap<u16, String>,
    /// Optional path to the TOML file that defined this enum.
    #[serde(skip)]
    pub source_file: Option<String>,
}

impl EnumDefinition {
    /// Parses a single numeric enum variant key in decimal, hex (`0x`/`$`), or binary (`0b`/`%`).
    fn parse_variant_key(key: &str) -> Result<u16, String> {
        let k_trimmed = key.trim();
        let parsed_val = if let Some(hex) = k_trimmed
            .strip_prefix("0x")
            .or_else(|| k_trimmed.strip_prefix("0X"))
        {
            u16::from_str_radix(hex, 16)
        } else if let Some(hex) = k_trimmed.strip_prefix('$') {
            u16::from_str_radix(hex, 16)
        } else if let Some(bin) = k_trimmed
            .strip_prefix("0b")
            .or_else(|| k_trimmed.strip_prefix("0B"))
        {
            u16::from_str_radix(bin, 2)
        } else if let Some(bin) = k_trimmed.strip_prefix('%') {
            u16::from_str_radix(bin, 2)
        } else {
            k_trimmed.parse::<u16>()
        };

        parsed_val.map_err(|_| {
            format!(
                "Invalid numeric key '{k_trimmed}' in enum variants (expected u16 decimal, 0x/$ hex, or 0b/% binary)"
            )
        })
    }

    /// Parses string keys from a raw map into a `BTreeMap<u16, String>`, returning an error on the
    /// first invalid numeric key.
    ///
    /// Keys can use decimal (`"10"`), hexadecimal (`"0x0A"` or `"$0A"`), or
    /// binary (`"0b0101"` or `"%0101"`) notation.
    ///
    /// # Errors
    ///
    /// Returns an error string when any key cannot be parsed as a 16-bit unsigned integer.
    pub fn try_parse_variants(
        raw: BTreeMap<String, String>,
    ) -> Result<BTreeMap<u16, String>, String> {
        let mut parsed = BTreeMap::new();
        for (k, v) in raw {
            let val = Self::parse_variant_key(&k)?;
            parsed.insert(val, v);
        }
        Ok(parsed)
    }

    /// Parses string keys from a raw TOML map into a `BTreeMap<u16, String>`, skipping invalid keys.
    ///
    /// Keys can use decimal (`"10"`), hexadecimal (`"0x0A"` or `"$0A"`), or
    /// binary (`"0b0101"` or `"%0101"`) notation.
    #[must_use]
    pub fn parse_variants(raw: BTreeMap<String, String>) -> BTreeMap<u16, String> {
        let mut parsed = BTreeMap::new();
        for (k, v) in raw {
            match Self::parse_variant_key(&k) {
                Ok(val) => {
                    parsed.insert(val, v);
                }
                Err(_) => {
                    log::warn!("Invalid numeric key in enum variants: {}", k.trim());
                }
            }
        }
        parsed
    }
}

/// TOML-serializable representation of an [`EnumDefinition`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RawEnumDefinition {
    /// Identifier of the enum type.
    pub name: String,
    /// Optional human-readable description of the enum.
    pub description: Option<String>,
    /// Unparsed map from numeric key string to variant name.
    pub variants: BTreeMap<String, String>,
}

impl From<RawEnumDefinition> for EnumDefinition {
    fn from(raw: RawEnumDefinition) -> Self {
        Self {
            name: raw.name,
            description: raw.description,
            variants: EnumDefinition::parse_variants(raw.variants),
            source_file: None,
        }
    }
}

impl From<EnumDefinition> for RawEnumDefinition {
    fn from(def: EnumDefinition) -> Self {
        let mut variants = BTreeMap::new();
        for (k, v) in def.variants {
            variants.insert(format!("0x{k:02X}"), v);
        }
        Self {
            name: def.name,
            description: def.description,
            variants,
        }
    }
}

/// Controls whether [`AppState::apply_settings_change`](crate::state::AppState::apply_settings_change)
/// reloads platform labels and system comments from assets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssetReload {
    /// Retain currently loaded system labels and comments.
    Keep,
    /// Reload system labels and comments for the active system and enabled features.
    Reload,
}

/// Controls whether [`AppState::apply_settings_change`](crate::state::AppState::apply_settings_change)
/// runs a fresh auto-analysis pass before re-disassembling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reanalysis {
    /// Only refresh the disassembly without running a new analysis pass.
    Skip,
    /// Re-run auto-analysis when automatic analysis is enabled.
    Run,
}

/// Controls whether external label equates include inline cross-reference summaries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExternalXRefs {
    /// Omit cross-reference lists from external equate comments.
    Omit,
    /// Append cross-reference lists to external equate comments.
    Include,
}

/// Controls whether [`AppState::save_project`](crate::state::AppState::save_project)
/// records the saved path in the global user configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GlobalConfigUpdate {
    /// Save only the `.regen2000proj` file without modifying user-wide recent-projects state.
    Skip,
    /// Update `last_project_path` and recent projects in [`SystemConfig`](crate::config::SystemConfig).
    Update,
}

/// Scope visibility of a plain user label identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LabelLocality {
    /// Global user label resolved across the whole program.
    Global,
    /// Scope-local user label (`LabelType::LocalUserDefined`) prefixed per assembler syntax.
    Local,
}

/// Instruction addressing width applied when resolving or formatting symbolic offsets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OffsetAddressing {
    /// Full 16-bit addressing; any valid 16-bit base address is allowed and formatted at full width.
    Absolute,
    /// Zero-page 8-bit addressing; base addresses must fit in `$0000..=$00FF` and format as 8-bit.
    ZeroPage,
}

impl LabelLocality {
    /// Converts a legacy boolean locality flag into [`LabelLocality`].
    #[must_use]
    pub(crate) const fn from_local(is_local: bool) -> Self {
        if is_local { Self::Local } else { Self::Global }
    }

    /// Returns `true` when this locality represents a scope-local label.
    #[must_use]
    pub(crate) const fn is_local(self) -> bool {
        matches!(self, Self::Local)
    }
}

impl OffsetAddressing {
    /// Selects [`OffsetAddressing::ZeroPage`] when `addr` is in `$0000..=$00FF`,
    /// otherwise [`OffsetAddressing::Absolute`].
    #[must_use]
    pub const fn for_address(addr: Addr) -> Self {
        if addr.0 <= 0x00FF {
            Self::ZeroPage
        } else {
            Self::Absolute
        }
    }

    /// Converts a zero-page mode flag into [`OffsetAddressing`].
    #[must_use]
    pub(crate) const fn from_zero_page(is_zero_page: bool) -> Self {
        if is_zero_page {
            Self::ZeroPage
        } else {
            Self::Absolute
        }
    }

    /// Returns `true` when symbolic base resolution and formatting use 8-bit zero-page mode.
    #[must_use]
    pub(crate) const fn is_zero_page(self) -> bool {
        matches!(self, Self::ZeroPage)
    }
}

/// Inclusive 16-bit 6502 address range (`start..=end`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AddrSpan {
    /// Inclusive lower 6502 address.
    pub start: Addr,
    /// Inclusive upper 6502 address.
    pub end: Addr,
}

/// Inclusive zero-based byte offset span or 6502 `usize` address span (`start..=end`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct OffsetSpan {
    /// Inclusive lower bound.
    pub start: usize,
    /// Inclusive upper bound.
    pub end: usize,
}

/// Effective operand target resolved at a single disassembly address or byte site.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EffectiveTarget {
    /// 6502 address of the referencing instruction or pointer item.
    pub site_addr: Addr,
    /// Raw 16-bit target decoded before symbolic offset substitution.
    pub raw_target: Addr,
    /// Addressing width used at [`Self::site_addr`].
    pub addressing: OffsetAddressing,
}

/// Suggested symbolic offset expression and default scope for a target address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolicOffsetSuggestion {
    /// Formatted symbolic offset expression, or empty if no suggestion matches.
    pub expression: String,
    /// Whether the UI defaults to a global Tier 2 `address_offset` rather than Tier 1 `operand_offset`.
    pub default_is_global: bool,
}

/// Pending Tier 1 or Tier 2 [`SymbolicOffset`] update (or `None` to clear) targeting a [`Location`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SymbolicOffsetUpdate {
    /// Destination site (Tier 1) or target (Tier 2) [`Location`].
    pub location: Location,
    /// Replacement [`SymbolicOffset`], or `None` to clear the existing binding.
    pub offset: Option<SymbolicOffset>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_target_system_serde_roundtrip() {
        let systems = vec![
            TargetSystem::C64,
            TargetSystem::C128,
            TargetSystem::Vic20,
            TargetSystem::Pet20,
            TargetSystem::Pet40,
            TargetSystem::Plus4,
            TargetSystem::C16,
            TargetSystem::C1541,
            TargetSystem::C1571,
            TargetSystem::C1581,
            TargetSystem::Custom("Atari 800".into()),
        ];

        for sys in systems {
            let json = serde_json::to_string(&sys).expect("serialize target system");
            let deserialized: TargetSystem =
                serde_json::from_str(&json).expect("deserialize target system");
            assert_eq!(sys, deserialized, "Serde roundtrip failed for {sys}");
        }
    }

    #[test]
    fn test_target_system_alias_resolution() {
        assert_eq!(TargetSystem::from_str("c64").ok(), Some(TargetSystem::C64));
        assert_eq!(
            TargetSystem::from_str("Commodore 64").ok(),
            Some(TargetSystem::C64)
        );
        assert_eq!(
            TargetSystem::from_str("Commodore64").ok(),
            Some(TargetSystem::C64)
        );
        assert_eq!(TargetSystem::from_str("c-64").ok(), Some(TargetSystem::C64));
        assert_eq!(
            TargetSystem::from_str("commodore_64").ok(),
            Some(TargetSystem::C64)
        );

        assert_eq!(
            TargetSystem::from_str("c128").ok(),
            Some(TargetSystem::C128)
        );
        assert_eq!(
            TargetSystem::from_str("Commodore128").ok(),
            Some(TargetSystem::C128)
        );
        assert_eq!(
            TargetSystem::from_str("vic20").ok(),
            Some(TargetSystem::Vic20)
        );
        assert_eq!(
            TargetSystem::from_str("CommodoreVIC20").ok(),
            Some(TargetSystem::Vic20)
        );
        assert_eq!(
            TargetSystem::from_str("CommodorePET20").ok(),
            Some(TargetSystem::Pet20)
        );
        assert_eq!(
            TargetSystem::from_str("pet40").ok(),
            Some(TargetSystem::Pet40)
        );
        assert_eq!(
            TargetSystem::from_str("CommodorePET40").ok(),
            Some(TargetSystem::Pet40)
        );
        assert_eq!(
            TargetSystem::from_str("plus4").ok(),
            Some(TargetSystem::Plus4)
        );
        assert_eq!(
            TargetSystem::from_str("CommodorePlus4").ok(),
            Some(TargetSystem::Plus4)
        );
        assert_eq!(
            TargetSystem::from_str("c1541").ok(),
            Some(TargetSystem::C1541)
        );
        assert_eq!(
            TargetSystem::from_str("Commodore1541").ok(),
            Some(TargetSystem::C1541)
        );

        let custom = TargetSystem::from_str("Unknown Machine").ok();
        assert_eq!(custom, Some(TargetSystem::Custom("Unknown Machine".into())));
    }

    #[test]
    fn test_target_system_partial_eq_consistency() {
        let sys = TargetSystem::C64;
        // TargetSystem == str / &str / String
        assert_eq!(sys, "Commodore 64");
        assert_eq!(sys, "commodore 64");
        assert_eq!(sys, String::from("Commodore 64"));

        // Symmetric: str / &str / String == TargetSystem
        assert_eq!("Commodore 64", sys);
        assert_eq!("commodore 64", sys);
        assert_eq!(&"Commodore 64", &sys);
        assert_eq!(String::from("Commodore 64"), sys);

        // Short aliases
        assert_eq!(TargetSystem::C64, "c64");
        assert_eq!("c64", TargetSystem::C64);
        assert_eq!(TargetSystem::C64, "commodore 64");
        assert_eq!(TargetSystem::Vic20, "vic20");
        assert_eq!(TargetSystem::Plus4, "plus4");
        assert_eq!(TargetSystem::C1541, "c1541");
        assert_ne!(TargetSystem::C64, "c128");

        // Custom variants
        let custom = TargetSystem::Custom("CustomSystem".into());
        assert_eq!(custom, "CustomSystem");
        assert_eq!("CustomSystem", custom);
        assert_eq!(&custom, &"CustomSystem");
        assert_eq!(&"CustomSystem", &custom);

        // Transitivity & Custom vs Standard equivalence
        let custom_c64 = TargetSystem::Custom("c64".into());
        let std_c64 = TargetSystem::C64;
        let str_c64 = "c64";

        assert_eq!(custom_c64, std_c64);
        assert_eq!(std_c64, custom_c64);
        assert_eq!(custom_c64, str_c64);
        assert_eq!(str_c64, custom_c64);
        assert_eq!(std_c64, str_c64);
        assert_eq!(str_c64, std_c64);

        // Case-insensitivity for custom variants
        let custom_lower = TargetSystem::Custom("my_sys".into());
        let custom_upper = TargetSystem::Custom("MY_SYS".into());
        assert_eq!(custom_lower, custom_upper);
        assert_eq!(custom_upper, custom_lower);
        assert_eq!(custom_lower, "MY_SYS");
        assert_eq!("my_sys", custom_upper);
    }

    #[test]
    fn test_target_system_pet_and_drive_hardware_specs() {
        // PET video RAM
        assert_eq!(TargetSystem::Pet20.screen_ram(), Some(0x8000..=0x87CF));
        assert_eq!(TargetSystem::Pet40.screen_ram(), Some(0x8000..=0x87CF));

        // PET BASIC ROM
        assert!(TargetSystem::Pet40.is_in_basic_rom(0xC000));
        assert!(TargetSystem::Pet40.is_in_basic_rom(0xDFFF));
        assert!(!TargetSystem::Pet40.is_in_basic_rom(0xA000));

        // Disk Drive RAM start & BASIC ROM
        for drive in [
            TargetSystem::C1541,
            TargetSystem::C1571,
            TargetSystem::C1581,
        ] {
            assert_eq!(drive.ram_start(), 0x0000);
            assert_eq!(drive.default_basic_start(), 0x0000);
            assert!(!drive.is_in_basic_rom(0xA000));
            assert!(!drive.is_in_basic_rom(0xC000));
        }

        // BASIC exec entry
        assert!(TargetSystem::C64.is_basic_exec_entry(0xA7AE));
        assert!(!TargetSystem::C128.is_basic_exec_entry(0xA7AE));
    }

    #[test]
    fn test_target_system_to_target_machine_conversion() {
        let cases = [
            (TargetSystem::C64, TargetMachine::C64),
            (TargetSystem::C128, TargetMachine::C128),
            (TargetSystem::Vic20, TargetMachine::Vic20),
            (TargetSystem::Pet20, TargetMachine::Pet20),
            (TargetSystem::Pet40, TargetMachine::Pet40),
            (TargetSystem::Plus4, TargetMachine::Plus4),
            (TargetSystem::C16, TargetMachine::C16),
            (TargetSystem::C1541, TargetMachine::C1541),
            (TargetSystem::C1571, TargetMachine::C1571),
            (TargetSystem::C1581, TargetMachine::C1581),
            (
                TargetSystem::Custom("Homebrew".into()),
                TargetMachine::Custom,
            ),
            (
                TargetSystem::Custom("Commodore 64".into()),
                TargetMachine::Custom,
            ),
        ];

        for (sys, expected_machine) in cases {
            assert_eq!(
                TargetMachine::from(&sys),
                expected_machine,
                "From<&TargetSystem> mismatch for {sys:?}"
            );
            assert_eq!(
                TargetMachine::from(sys.clone()),
                expected_machine,
                "From<TargetSystem> mismatch for {sys:?}"
            );
        }

        let custom_c64 = TargetSystem::Custom("Commodore 64".into());
        assert!(!custom_c64.is_c64());
        assert_ne!(TargetMachine::from(&custom_c64), TargetMachine::C64);
    }

    #[test]
    fn test_target_system_delegates_all_hardware_methods_to_target_machine() {
        let systems = [
            TargetSystem::C64,
            TargetSystem::C128,
            TargetSystem::Vic20,
            TargetSystem::Pet20,
            TargetSystem::Pet40,
            TargetSystem::Plus4,
            TargetSystem::C16,
            TargetSystem::C1541,
            TargetSystem::C1571,
            TargetSystem::C1581,
            TargetSystem::Custom("Homebrew".into()),
            TargetSystem::Custom("Commodore 64".into()),
        ];

        let probe_addrs = [
            0x0400, 0x4000, 0x8000, 0x9000, 0xA000, 0xA7AE, 0xC000, 0xD000, 0xDFFF, 0xE000, 0xE800,
            0xFF00,
        ];

        for sys in &systems {
            let machine = TargetMachine::from(sys);
            assert_eq!(sys.is_c64(), machine.is_c64(), "is_c64 mismatch for {sys}");
            assert_eq!(
                sys.ram_start(),
                machine.ram_start(),
                "ram_start mismatch for {sys}"
            );
            assert_eq!(
                sys.default_basic_start(),
                machine.default_basic_start(),
                "default_basic_start mismatch for {sys}"
            );
            assert_eq!(
                sys.screen_ram(),
                machine.screen_ram(),
                "screen_ram mismatch for {sys}"
            );
            assert_eq!(
                sys.default_irq(),
                machine.default_irq(),
                "default_irq mismatch for {sys}"
            );
            assert_eq!(
                sys.memory_boundaries(),
                machine.memory_boundaries(),
                "memory_boundaries mismatch for {sys}"
            );
            assert_eq!(
                sys.io_range(),
                machine.io_range(),
                "io_range mismatch for {sys}"
            );
            assert_eq!(
                sys.is_commodore_basic(),
                machine.is_commodore_basic(),
                "is_commodore_basic mismatch for {sys}"
            );
            assert_eq!(
                sys.ram_ceiling(),
                machine.ram_ceiling(),
                "ram_ceiling mismatch for {sys}"
            );
            for addr in probe_addrs {
                assert_eq!(
                    sys.is_in_io(addr),
                    machine.is_in_io(addr),
                    "is_in_io({addr:#06X}) mismatch for {sys}"
                );
                assert_eq!(
                    sys.is_in_basic_rom(addr),
                    machine.is_in_basic_rom(addr),
                    "is_in_basic_rom({addr:#06X}) mismatch for {sys}"
                );
                assert_eq!(
                    sys.is_in_kernal_rom(addr),
                    machine.is_in_kernal_rom(addr),
                    "is_in_kernal_rom({addr:#06X}) mismatch for {sys}"
                );
                assert_eq!(
                    sys.is_basic_exec_entry(addr),
                    machine.is_basic_exec_entry(addr),
                    "is_basic_exec_entry({addr:#06X}) mismatch for {sys}"
                );
            }
        }
    }

    #[test]
    fn test_target_system_serde_visit_string() {
        let json_owned_str = "\"c64\"".to_string();
        let deserialized: TargetSystem =
            serde_json::from_str(&json_owned_str).expect("deserialize owned string");
        assert_eq!(deserialized, TargetSystem::C64);
    }

    #[test]
    fn test_block_type_matches_filter() {
        assert!(BlockType::Code.matches_filter("Code"));
        assert!(BlockType::Code.matches_filter("code"));
        assert!(BlockType::DataByte.matches_filter("Byte"));
        assert!(BlockType::DataByte.matches_filter("data_byte"));
        assert!(BlockType::DataWord.matches_filter("Word"));
        assert!(BlockType::DataWord.matches_filter("data_word"));
        assert!(BlockType::Address.matches_filter("address"));
        assert!(BlockType::PetsciiText.matches_filter("PETSCII Text"));
        assert!(BlockType::PetsciiText.matches_filter("PETSCII"));
        assert!(BlockType::PetsciiText.matches_filter("petscii"));
        assert!(BlockType::ScreencodeText.matches_filter("Screencode Text"));
        assert!(BlockType::ScreencodeText.matches_filter("Screencode"));
        assert!(BlockType::ScreencodeText.matches_filter("screencode"));
        assert!(BlockType::LoHiAddress.matches_filter("Lo/Hi Address"));
        assert!(BlockType::LoHiAddress.matches_filter("lo_hi_address"));
        assert!(BlockType::HiLoAddress.matches_filter("Hi/Lo Address"));
        assert!(BlockType::HiLoAddress.matches_filter("hi_lo_address"));
        assert!(BlockType::LoHiWord.matches_filter("Lo/Hi Word"));
        assert!(BlockType::LoHiWord.matches_filter("lo_hi_word"));
        assert!(BlockType::HiLoWord.matches_filter("Hi/Lo Word"));
        assert!(BlockType::HiLoWord.matches_filter("hi_lo_word"));
        assert!(BlockType::ExternalFile.matches_filter("External File"));
        assert!(BlockType::ExternalFile.matches_filter("external_file"));
        assert!(BlockType::Undefined.matches_filter("Undefined"));
        assert!(BlockType::Undefined.matches_filter("undefined"));
        assert!(!BlockType::Code.matches_filter("Undefined"));
    }

    #[test]
    fn test_xref_kind_badges_and_as_str() {
        let cases = [
            (XRefKind::Read, "[R]", "read"),
            (XRefKind::Write, "[W]", "write"),
            (XRefKind::ReadModifyWrite, "[R/W]", "read_modify_write"),
            (XRefKind::Call, "[C]", "call"),
            (XRefKind::Jump, "[J]", "jump"),
            (XRefKind::Offset, "[O]", "offset"),
        ];

        for (kind, expected_badge, expected_str) in cases {
            assert_eq!(kind.badge(), expected_badge);
            assert_eq!(kind.as_str(), expected_str);
            assert_eq!(kind.to_string(), expected_badge);
        }
    }

    #[test]
    fn test_xref_ordering_and_deduplication() {
        let mut refs = vec![
            XRef::new(Addr(0x2000), XRefKind::Jump),
            XRef::new(Addr(0x1000), XRefKind::Offset),
            XRef::new(Addr(0x1000), XRefKind::Read),
            XRef::new(Addr(0x1000), XRefKind::Write),
            XRef::new(Addr(0x1000), XRefKind::ReadModifyWrite),
            XRef::new(Addr(0x1000), XRefKind::Call),
            XRef::new(Addr(0x1000), XRefKind::Jump),
            // Exact duplicates
            XRef::new(Addr(0x1000), XRefKind::Read),
            XRef::new(Addr(0x2000), XRefKind::Jump),
        ];

        refs.sort_unstable();
        refs.dedup();

        assert_eq!(
            refs,
            vec![
                XRef::new(Addr(0x1000), XRefKind::Read),
                XRef::new(Addr(0x1000), XRefKind::Write),
                XRef::new(Addr(0x1000), XRefKind::ReadModifyWrite),
                XRef::new(Addr(0x1000), XRefKind::Call),
                XRef::new(Addr(0x1000), XRefKind::Jump),
                XRef::new(Addr(0x1000), XRefKind::Offset),
                XRef::new(Addr(0x2000), XRefKind::Jump),
            ]
        );
    }

    use super::super::address_map::{AddressRegion, RegionKind};

    fn ext_base(addr: u16) -> SymbolicOffsetBase {
        SymbolicOffsetBase::Location(Location::external_base(Addr(addr)))
    }

    #[test]
    fn test_xref_ordering_across_overlays_at_same_pc() {
        let mut refs = vec![
            XRef::new_with_offset(Addr(0x0340), 0x108B, XRefKind::Call),
            XRef::new_with_offset(Addr(0x0340), 0x100B, XRefKind::Call),
            // Duplicate offset/from/kind should dedup, while distinct offsets must remain distinct
            XRef::new_with_offset(Addr(0x0340), 0x100B, XRefKind::Call),
        ];

        refs.sort_unstable();
        refs.dedup();

        assert_eq!(
            refs,
            vec![
                XRef::new_with_offset(Addr(0x0340), 0x100B, XRefKind::Call),
                XRef::new_with_offset(Addr(0x0340), 0x108B, XRefKind::Call),
            ]
        );
    }

    #[test]
    fn test_symbolic_offset_base_resolution_and_staleness() {
        let mut r1 = AddressRegion {
            id: RegionId(1),
            file_start: 0x0100,
            file_end: 0x0120,
            kind: RegionKind::Relocated {
                runtime_origin: Addr(0x0334),
            },
            name: Some("stub".to_string()),
            pre_label: Some("stub_src".to_string()),
            disallow_inward: false,
            disallow_outward: false,
        };
        let map = AddressMap::try_new(Addr(0x0800), vec![r1.clone()], 0x0200)
            .expect("valid map for symbolic offset test");

        // Offset inside R1: file_start + 0x10 -> runtime $0344
        let sym_loc = SymbolicOffset {
            base: SymbolicOffsetBase::Location(Location::Offset(0x0110)),
            offset: 2,
            radix: OffsetRadix::Decimal,
        };
        assert_eq!(sym_loc.base_addr(&map), Some(Addr(0x0344)));
        assert_eq!(sym_loc.effective_address(&map), Some(Addr(0x0346)));
        assert!(sym_loc.matches_target(Addr(0x0346), &map));

        // PreLabel of R1: physical_addr(0x0100) = $0900
        let sym_pre = SymbolicOffset {
            base: SymbolicOffsetBase::PreLabel(RegionId(1)),
            offset: -1,
            radix: OffsetRadix::Decimal,
        };
        assert_eq!(sym_pre.base_addr(&map), Some(Addr(0x0900)));
        assert_eq!(sym_pre.effective_address(&map), Some(Addr(0x08FF)));
        assert!(sym_pre.matches_target(Addr(0x08FF), &map));

        // Move R1's runtime_origin: sym_loc no longer matches $0346
        r1.kind = RegionKind::Relocated {
            runtime_origin: Addr(0x0400),
        };
        let moved_map =
            AddressMap::try_new(Addr(0x0800), vec![r1.clone()], 0x0200).expect("valid moved map");
        assert_eq!(sym_loc.effective_address(&moved_map), Some(Addr(0x0412)));
        assert!(!sym_loc.matches_target(Addr(0x0346), &moved_map));

        // Convert R1 to NonAddressable: base_addr returns None and matches_target returns false
        r1.kind = RegionKind::NonAddressable;
        let na_map =
            AddressMap::try_new(Addr(0x0800), vec![r1], 0x0200).expect("valid non-addressable map");
        assert_eq!(sym_loc.base_addr(&na_map), None);
        assert_eq!(sym_loc.effective_address(&na_map), None);
        assert!(!sym_loc.matches_target(Addr(0x0346), &na_map));
    }

    #[test]
    fn test_symbolic_offset_effective_address_and_non_wrapping_bounds() {
        let map = AddressMap::new(Addr::ZERO);

        // 1. Strict non-wrapping lower bound ($0000 - 1)
        let underflow = SymbolicOffset {
            base: ext_base(0x0000),
            offset: -1,
            radix: OffsetRadix::Decimal,
        };
        assert_eq!(underflow.effective_address(&map), None);
        assert!(!underflow.matches_target(Addr(0xFFFF), &map));
        assert!(!underflow.matches_target(Addr(0x0000), &map));

        // 2. Strict non-wrapping upper bound ($FFFF + 1)
        let overflow = SymbolicOffset {
            base: ext_base(0xFFFF),
            offset: 1,
            radix: OffsetRadix::Decimal,
        };
        assert_eq!(overflow.effective_address(&map), None);
        assert!(!overflow.matches_target(Addr(0x0000), &map));
        assert!(!overflow.matches_target(Addr(0xFFFF), &map));

        // 3. Exact boundary hits
        let exact_zero = SymbolicOffset {
            base: ext_base(0x0001),
            offset: -1,
            radix: OffsetRadix::Decimal,
        };
        assert_eq!(exact_zero.effective_address(&map), Some(Addr(0x0000)));
        assert!(exact_zero.matches_target(Addr(0x0000), &map));

        let exact_ffff = SymbolicOffset {
            base: ext_base(0xFFFE),
            offset: 1,
            radix: OffsetRadix::Decimal,
        };
        assert_eq!(exact_ffff.effective_address(&map), Some(Addr(0xFFFF)));
        assert!(exact_ffff.matches_target(Addr(0xFFFF), &map));

        // 4. i16::MIN (-32768) and i16::MAX (32767) extremes
        let min_ok = SymbolicOffset {
            base: ext_base(0x8000),
            offset: i16::MIN,
            radix: OffsetRadix::Decimal,
        };
        assert_eq!(min_ok.effective_address(&map), Some(Addr(0x0000)));
        assert!(min_ok.matches_target(Addr(0x0000), &map));

        let min_underflow = SymbolicOffset {
            base: ext_base(0x7FFF),
            offset: i16::MIN,
            radix: OffsetRadix::Decimal,
        };
        assert_eq!(min_underflow.effective_address(&map), None);

        let max_ok = SymbolicOffset {
            base: ext_base(0x8000),
            offset: i16::MAX,
            radix: OffsetRadix::Decimal,
        };
        assert_eq!(max_ok.effective_address(&map), Some(Addr(0xFFFF)));
        assert!(max_ok.matches_target(Addr(0xFFFF), &map));

        let max_overflow = SymbolicOffset {
            base: ext_base(0x8001),
            offset: i16::MAX,
            radix: OffsetRadix::Decimal,
        };
        assert_eq!(max_overflow.effective_address(&map), None);
    }

    #[test]
    fn test_symbolic_offset_zero_displacement_rejected_and_from_base_and_effective() {
        let map = AddressMap::new(Addr::ZERO);
        let zero_sym = SymbolicOffset {
            base: ext_base(0x1000),
            offset: 0,
            radix: OffsetRadix::Decimal,
        };
        assert!(!zero_sym.matches_target(Addr(0x1000), &map));

        assert_eq!(
            SymbolicOffset::from_base_and_effective(
                ext_base(0x1000),
                Addr(0x1000),
                OffsetRadix::Decimal,
                &map,
            ),
            None
        );
        assert_eq!(
            SymbolicOffset::from_base_and_effective(
                ext_base(0x00FB),
                Addr(0x00FC),
                OffsetRadix::Decimal,
                &map,
            ),
            Some(SymbolicOffset {
                base: ext_base(0x00FB),
                offset: 1,
                radix: OffsetRadix::Decimal,
            })
        );
        assert_eq!(
            SymbolicOffset::from_base_and_effective(
                ext_base(0xC100),
                Addr(0xC0FF),
                OffsetRadix::Hex,
                &map,
            ),
            Some(SymbolicOffset {
                base: ext_base(0xC100),
                offset: -1,
                radix: OffsetRadix::Hex,
            })
        );
        // +65535 and -65535 exceed i16 range
        assert_eq!(
            SymbolicOffset::from_base_and_effective(
                ext_base(0x0000),
                Addr(0xFFFF),
                OffsetRadix::Decimal,
                &map,
            ),
            None
        );
        assert_eq!(
            SymbolicOffset::from_base_and_effective(
                ext_base(0xFFFF),
                Addr(0x0000),
                OffsetRadix::Decimal,
                &map,
            ),
            None
        );
    }

    #[test]
    fn test_symbolic_offset_format_displacement_and_expression() {
        // 1. Decimal positive and negative
        let zp_hi = SymbolicOffset {
            base: ext_base(0x00FB),
            offset: 1,
            radix: OffsetRadix::Decimal,
        };
        assert_eq!(zp_hi.format_displacement(), " + 1");
        assert_eq!(
            zp_hi.format_expression("zp_ptr", OffsetParentheses::Bare),
            "zp_ptr + 1"
        );
        assert_eq!(
            zp_hi.format_expression("zp_ptr", OffsetParentheses::Parenthesized),
            "(zp_ptr + 1)"
        );

        let rts_sub = SymbolicOffset {
            base: ext_base(0xC100),
            offset: -1,
            radix: OffsetRadix::Decimal,
        };
        assert_eq!(rts_sub.format_displacement(), " - 1");
        assert_eq!(
            rts_sub.format_expression("sub_C100", OffsetParentheses::Bare),
            "sub_C100 - 1"
        );
        assert_eq!(
            rts_sub.format_expression("sub_C100", OffsetParentheses::Parenthesized),
            "(sub_C100 - 1)"
        );

        let screen_row = SymbolicOffset {
            base: ext_base(0x0400),
            offset: 40,
            radix: OffsetRadix::Decimal,
        };
        assert_eq!(
            screen_row.format_expression("SCREEN_RAM", OffsetParentheses::Bare),
            "SCREEN_RAM + 40"
        );

        // 2. Hex positive, negative, and i16::MIN (-32768 -> $8000 without overflow panic)
        let screen_hex = SymbolicOffset {
            base: ext_base(0x0400),
            offset: 0x28,
            radix: OffsetRadix::Hex,
        };
        assert_eq!(
            screen_hex.format_expression("SCREEN_RAM", OffsetParentheses::Bare),
            "SCREEN_RAM + $28"
        );
        assert_eq!(
            screen_hex.format_expression("SCREEN_RAM", OffsetParentheses::Parenthesized),
            "(SCREEN_RAM + $28)"
        );

        let table_neg_hex = SymbolicOffset {
            base: ext_base(0x2000),
            offset: -0x10,
            radix: OffsetRadix::Hex,
        };
        assert_eq!(
            table_neg_hex.format_expression("table", OffsetParentheses::Bare),
            "table - $10"
        );
        assert_eq!(
            table_neg_hex.format_expression("table", OffsetParentheses::Parenthesized),
            "(table - $10)"
        );

        let min_hex = SymbolicOffset {
            base: ext_base(0x8000),
            offset: i16::MIN,
            radix: OffsetRadix::Hex,
        };
        assert_eq!(
            min_hex.format_expression("base", OffsetParentheses::Bare),
            "base - $8000"
        );

        // 3. Defensive offset == 0 never wraps in redundant parentheses
        let zero = SymbolicOffset {
            base: ext_base(0xC100),
            offset: 0,
            radix: OffsetRadix::Decimal,
        };
        assert_eq!(
            zero.format_expression("sub_C100", OffsetParentheses::Bare),
            "sub_C100"
        );
        assert_eq!(
            zero.format_expression("sub_C100", OffsetParentheses::Parenthesized),
            "sub_C100"
        );
        assert_eq!(OffsetParentheses::default(), OffsetParentheses::Bare);
        assert_eq!(OffsetRadix::default(), OffsetRadix::Decimal);
        assert_eq!(OffsetRadix::Decimal.to_string(), "decimal");
        assert_eq!(OffsetRadix::Hex.to_string(), "hex");
    }

    #[test]
    fn test_label_type_normalize_for_address() {
        let unchanged_variants = [
            LabelType::Subroutine,
            LabelType::Jump,
            LabelType::Branch,
            LabelType::Return,
            LabelType::ExternalJump,
            LabelType::Predefined,
            LabelType::UserDefined,
            LabelType::LocalUserDefined,
        ];

        for addr in [Addr(0x0100), Addr(0xC000)] {
            assert_eq!(
                LabelType::ZeroPageField.normalize_for_address(addr),
                LabelType::Field
            );
            assert_eq!(
                LabelType::ZeroPageAbsoluteAddress.normalize_for_address(addr),
                LabelType::AbsoluteAddress
            );
            assert_eq!(
                LabelType::ZeroPagePointer.normalize_for_address(addr),
                LabelType::Pointer
            );
            assert_eq!(
                LabelType::Field.normalize_for_address(addr),
                LabelType::Field
            );
            assert_eq!(
                LabelType::AbsoluteAddress.normalize_for_address(addr),
                LabelType::AbsoluteAddress
            );
            assert_eq!(
                LabelType::Pointer.normalize_for_address(addr),
                LabelType::Pointer
            );
            for variant in unchanged_variants {
                assert_eq!(variant.normalize_for_address(addr), variant);
            }
        }

        for addr in [Addr(0x0000), Addr(0x00FF)] {
            assert_eq!(
                LabelType::Field.normalize_for_address(addr),
                LabelType::ZeroPageField
            );
            assert_eq!(
                LabelType::AbsoluteAddress.normalize_for_address(addr),
                LabelType::ZeroPageAbsoluteAddress
            );
            assert_eq!(
                LabelType::Pointer.normalize_for_address(addr),
                LabelType::ZeroPagePointer
            );
            assert_eq!(
                LabelType::ZeroPageField.normalize_for_address(addr),
                LabelType::ZeroPageField
            );
            assert_eq!(
                LabelType::ZeroPageAbsoluteAddress.normalize_for_address(addr),
                LabelType::ZeroPageAbsoluteAddress
            );
            assert_eq!(
                LabelType::ZeroPagePointer.normalize_for_address(addr),
                LabelType::ZeroPagePointer
            );
            for variant in unchanged_variants {
                assert_eq!(variant.normalize_for_address(addr), variant);
            }
        }

        assert_eq!(
            LabelType::ZeroPageField
                .normalize_for_address(Addr(0x0100))
                .format_label(0x0100),
            "f_0100"
        );
        assert_eq!(
            LabelType::Field
                .normalize_for_address(Addr(0x00FF))
                .format_label(0x00FF),
            "zpf_FF"
        );
    }
}
