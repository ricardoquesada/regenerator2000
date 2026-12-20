//! Commodore 8-bit cartridge entry-point detection, vector inspection, and import profile resolution.
//!
//! Identifies C64 `CBM80` (`$8000-$8008`), C64 Ultimax (`$FFFA-$FFFF`), VIC-20 `A0CBM`
//! (`$A000-$A008`), C128 Function ROM `CBM` (`$8000`/`$C000`), and Plus/4 & C16 `CBM` (`$8000`)
//! headers for `.crt` views, `.prg` payloads, and raw `.bin`/`.raw` ROM dumps, and resolves
//! origin and entry-point overrides when switching [`ImportProfile`] in `ImportContextDialog`.

use crate::cpu::{self, AddressingMode};
use crate::state::{Addr, System};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;

/// Base load address for C64 Generic (`CBM80`) cartridges (`$8000`).
const CBM80_ORIGIN: u16 = 0x8000;

/// Base load address for VIC-20 (`A0CBM`) cartridges (`$A000`).
const A0CBM_ORIGIN: u16 = 0xA000;

/// Base load address for C128 `ROML` and Plus/4 `C1LO`/`C2LO` (`CBM`) cartridges (`$8000`).
const CBM_LOW_ORIGIN: u16 = 0x8000;

/// Base load address for C128 `ROMH` (`CBM`) Function ROMs (`$C000`).
const CBM_HIGH_ORIGIN: u16 = 0xC000;

/// PETSCII `"CBM80"` magic bytes (`$C3 $C2 $CD $38 $30`) at offset `4..9` of a `$8000` cartridge.
pub(crate) const CBM80_MAGIC: &[u8; 5] = b"\xC3\xC2\xCD\x38\x30";

/// PETSCII `"A0CBM"` magic bytes (`$41 $30 $C3 $C2 $CD`) at offset `4..9` of a `$A000` VIC-20 cartridge.
pub(crate) const A0CBM_MAGIC: &[u8; 5] = b"\x41\x30\xC3\xC2\xCD";

/// Unshifted ASCII/PETSCII `"CBM"` magic bytes (`$43 $42 $4D`) at offset `7..10` of a C128 or Plus/4 cartridge.
pub(crate) const CBM_HEADER_MAGIC: &[u8; 3] = b"CBM";

/// Byte length of the 9-byte pointer-magic header used by `CBM80` and `A0CBM`.
pub(crate) const POINTER_MAGIC_HEADER_LEN: usize = 9;

/// Byte length of the 10-byte executable-entry `"CBM"` header used by C128 and Plus/4 cartridges.
pub(crate) const CBM_HEADER_LEN: usize = 10;

/// Exclusive upper bound of the 64 KiB 6502 address space (`$10000`).
pub(crate) const ADDRESS_SPACE_END: usize = 0x1_0000;

/// Maximum byte size of the Ultimax `ROMH` window (`$E000-$FFFF`, 8 KiB).
const ULTIMAX_MAX_ROMH_LEN: usize = 0x2000;

/// Maximum byte size addressable starting at `$8000` (`$8000-$FFFF`, 32 KiB).
const CBM80_MAX_WINDOW_LEN: usize = 0x8000;

/// Maximum byte size addressable starting at `$A000` (`$A000-$FFFF`, 24 KiB).
const VIC20_A0CBM_MAX_WINDOW_LEN: usize = 0x6000;

/// Maximum byte size addressable starting at `$8000` for C128/Plus/4 (`$8000-$FFFF`, 32 KiB).
const CBM_LOW_MAX_WINDOW_LEN: usize = 0x8000;

/// Maximum byte size addressable starting at `$C000` for C128 `ROMH` (`$C000-$FFFF`, 16 KiB).
const CBM_HIGH_MAX_WINDOW_LEN: usize = 0x4000;

/// Minimum byte length required to hold the 6502 hardware vector table (`$FFFA-$FFFF`).
pub(crate) const HARDWARE_VECTOR_TABLE_LEN: usize = 6;

/// Base address of the 6502 hardware NMI vector (`$FFFA`).
pub(crate) const HARDWARE_NMI_ADDR: u16 = 0xFFFA;

/// Base address of the 6502 hardware RESET vector (`$FFFC`).
const HARDWARE_RESET_ADDR: u16 = 0xFFFC;

/// Base address of the 6502 hardware IRQ/BRK vector (`$FFFE`).
const HARDWARE_IRQ_ADDR: u16 = 0xFFFE;

/// Fallback Ultimax `ROMH` base address (`$E000`).
const ULTIMAX_DEFAULT_ORIGIN: u16 = 0xE000;

/// Cartridge or binary import layout profile selectable in `ImportContextDialog`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[non_exhaustive]
pub enum ImportProfile {
    /// Plain binary or PRG without cartridge vector semantics.
    #[default]
    Standard,
    /// C64 Generic cartridge with `CBM80` autostart header at `$8000-$8008`.
    C64GenericCbm80,
    /// C64 Ultimax cartridge mapped at top of 64 KiB space (`$E000`/`$F000`/`$F800`..=`$FFFF`).
    C64Ultimax,
    /// VIC-20 cartridge with `A0CBM` autostart header at `$A000-$A008`.
    Vic20A0Cbm,
    /// Commodore 128 Function ROM with `CBM` header at `$8000` (`ROML`) or `$C000` (`ROMH`).
    C128FunctionRom,
    /// Commodore Plus/4 or C16 cartridge with `CBM` header at `$8000` (`C1LO`/`C2LO`).
    Plus4Cartridge,
}

impl ImportProfile {
    /// All known [`ImportProfile`] variants in canonical order.
    pub const ALL: [Self; 6] = [
        Self::Standard,
        Self::C64GenericCbm80,
        Self::C64Ultimax,
        Self::Vic20A0Cbm,
        Self::C128FunctionRom,
        Self::Plus4Cartridge,
    ];

    /// Profiles applicable when targeting `system` in `ImportContextDialog`.
    ///
    /// [`System::C16`] shares the Plus/4 `CBM` cartridge layout and maps to
    /// [`ImportProfile::Plus4Cartridge`].
    #[must_use]
    pub fn profiles_for_system(system: &System) -> &'static [Self] {
        match system {
            System::C64 => &[Self::Standard, Self::C64GenericCbm80, Self::C64Ultimax],
            System::Vic20 => &[Self::Standard, Self::Vic20A0Cbm],
            System::C128 => &[Self::Standard, Self::C128FunctionRom],
            System::Plus4 | System::C16 => &[Self::Standard, Self::Plus4Cartridge],
            _ => &[Self::Standard],
        }
    }

    /// Returns `true` when this profile is valid for `system`.
    #[must_use]
    pub fn is_compatible_with_system(self, system: &System) -> bool {
        Self::profiles_for_system(system).contains(&self)
    }

    /// Returns `true` for cartridge profiles identified by an explicit header magic string.
    #[must_use]
    pub const fn has_magic_signature(self) -> bool {
        matches!(
            self,
            Self::C64GenericCbm80 | Self::Vic20A0Cbm | Self::C128FunctionRom | Self::Plus4Cartridge
        )
    }

    /// Human-readable display label for `ImportContextDialog`.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Standard => "Standard",
            Self::C64GenericCbm80 => "C64 Generic (CBM80)",
            Self::C64Ultimax => "C64 Ultimax",
            Self::Vic20A0Cbm => "VIC-20 Cartridge (A0CBM)",
            Self::C128FunctionRom => "C128 Function ROM (CBM)",
            Self::Plus4Cartridge => "Plus/4 Cartridge (CBM)",
        }
    }
}

/// Semantic role of a cartridge vector discovered inside ROM data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CartridgeVectorKind {
    /// `CBM80` cold-start vector at `$8000-$8001`.
    Cbm80ColdStart,
    /// `CBM80` warm-start (`RESTORE`) vector at `$8002-$8003`.
    Cbm80WarmStart,
    /// 6502 hardware NMI vector at `$FFFA-$FFFB`.
    HardwareNmi,
    /// 6502 hardware RESET vector at `$FFFC-$FFFD`.
    HardwareReset,
    /// 6502 hardware IRQ/BRK vector at `$FFFE-$FFFF`.
    HardwareIrq,
    /// VIC-20 `A0CBM` cold-start vector at `$A000-$A001`.
    A0CbmColdStart,
    /// VIC-20 `A0CBM` warm-start (`RESTORE`) vector at `$A002-$A003`.
    A0CbmWarmStart,
    /// C128/Plus4 `CBM` cold-entry instruction (`+$00..+$02`).
    CbmColdEntry,
    /// C128/Plus4 `CBM` warm-entry stub (`+$03..+$05`).
    CbmWarmEntry,
}

/// A decoded 16-bit vector found inside a cartridge ROM image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CartridgeVector {
    /// Vector role.
    pub kind: CartridgeVectorKind,
    /// Memory address where the 2-byte little-endian pointer is stored.
    pub vector_addr: Addr,
    /// Decoded 16-bit target address.
    pub target: Addr,
    /// `true` if `target` falls inside the loaded ROM bounds and starts with a valid non-`BRK` opcode.
    pub target_in_rom: bool,
}

/// Result of analyzing a ROM buffer (`.crt` view, `.prg` payload, or raw `.bin`/`.raw`) for cartridge vectors.
#[must_use]
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CartridgeDetection {
    /// Detected import profile.
    pub profile: ImportProfile,
    /// Suggested target system when a cartridge profile matches.
    pub suggested_system: Option<System>,
    /// Suggested load origin address.
    pub suggested_origin: Option<Addr>,
    /// Primary execution entry point (`CBM80`/`A0CBM` cold-start, `CBM` entry, or Ultimax `RESET`).
    pub entry_point: Option<Addr>,
    /// All decoded vectors in table order.
    pub vectors: Vec<CartridgeVector>,
    /// Concise summary suitable for `ImportContextDialog` / `FileInfo`.
    pub summary: Option<String>,
}

/// Resolved origin, entry point, system, and diagnostic hint when switching [`ImportProfile`] in UI.
#[must_use]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileResolution {
    /// Resolved load origin address for the selected profile.
    pub origin: Addr,
    /// Resolved primary execution entry point for the selected profile.
    pub entry_point: Addr,
    /// Suggested target system for the selected profile.
    pub suggested_system: Option<System>,
    /// Optional human-readable vector summary or warning hint for `ImportContextDialog`.
    pub hint: Option<String>,
}

/// Analyzes `data` assuming it is mapped in 6502 memory starting at `origin`, scoped by an optional `system_hint`.
///
/// Checks `CBM80` at `$8000` and Ultimax `$FFFA-$FFFF` only when `system_hint` is `None` or C64;
/// `A0CBM` at `$A000` only when `system_hint` is `None` or VIC-20; and `CBM` at `$8000` (C128/Plus/4/C16)
/// or `$C000` (pinned to [`System::C128`] when `system_hint` is `None`). Returns
/// [`CartridgeDetection::default()`] ([`ImportProfile::Standard`]) when none match.
pub fn detect_at_origin_for_system(
    data: &[u8],
    origin: Addr,
    system_hint: Option<&System>,
) -> CartridgeDetection {
    let allow_c64 = system_hint.is_none_or(System::is_c64);
    let allow_vic20 = system_hint.is_none_or(|s| matches!(s, System::Vic20));
    let allow_cbm_low =
        system_hint.is_none_or(|s| matches!(s, System::C128 | System::Plus4 | System::C16));
    let allow_cbm_high = system_hint.is_none_or(|s| matches!(s, System::C128));

    if origin == Addr(CBM80_ORIGIN)
        && allow_c64
        && let Some(detection) = detect_cbm80(data, origin)
    {
        return detection;
    }

    if origin == Addr(A0CBM_ORIGIN)
        && allow_vic20
        && let Some(detection) = detect_a0cbm(data, origin)
    {
        return detection;
    }

    if ((origin == Addr(CBM_LOW_ORIGIN) && allow_cbm_low)
        || (origin == Addr(CBM_HIGH_ORIGIN) && allow_cbm_high))
        && let Some(detection) = {
            // Only C128 ROMH Function ROMs place a "CBM" autostart header at $C000;
            // Plus/4 carts map exclusively at $8000, so pin $C000 to C128 when unhinted.
            let cbm_hint =
                system_hint.or_else(|| (origin == Addr(CBM_HIGH_ORIGIN)).then_some(&System::C128));
            detect_cbm_header(data, origin, cbm_hint)
        }
    {
        return detection;
    }

    // Guard Ultimax behind `allow_c64` so 16 KiB C128 `ROMH` (`$C000-$FFFF`) views cannot false-trigger.
    if allow_c64 && let Some(detection) = detect_ultimax_at_origin(data, origin) {
        return detection;
    }

    CartridgeDetection::default()
}

/// Analyzes `data` assuming it is mapped in 6502 memory starting at `origin` with no system hint.
///
/// Delegates to [`detect_at_origin_for_system`] with `system_hint = None`.
pub fn detect_at_origin(data: &[u8], origin: Addr) -> CartridgeDetection {
    detect_at_origin_for_system(data, origin, None)
}

/// Detects a cartridge header inside a `.prg` payload whose 2-byte load header specifies `origin`.
///
/// Checks `CBM80` (`$8000`), `A0CBM` (`$A000`), `CBM` (`$8000` or `$C000`), and conservative Ultimax
/// `ROMH` layouts (`<= 8 KiB` ending at `$FFFF` whose `$FFFC` `RESET` vector lands on valid ROM code).
/// Standard BASIC `.prg` programs at `$0801`/`$1201`/`$1C01`/`$1001` return [`ImportProfile::Standard`].
pub fn detect_prg_cartridge(data: &[u8], origin: Addr) -> CartridgeDetection {
    if origin == Addr(CBM80_ORIGIN) {
        if let Some(detection) = detect_cbm80(data, origin) {
            return detection;
        }
        if let Some(detection) = detect_cbm_header(data, origin, None) {
            return detection;
        }
        return CartridgeDetection::default();
    }

    if origin == Addr(A0CBM_ORIGIN)
        && let Some(detection) = detect_a0cbm(data, origin)
    {
        return detection;
    }

    // Only C128 `ROMH` Function ROMs map a `"CBM"` header at `$C000`; Plus/4 carts map at `$8000`.
    if origin == Addr(CBM_HIGH_ORIGIN)
        && let Some(detection) = detect_cbm_header(data, origin, Some(&System::C128))
    {
        return detection;
    }

    if data.len() <= ULTIMAX_MAX_ROMH_LEN
        && let Some(detection) = detect_ultimax_at_origin(data, origin)
        && has_valid_ultimax_reset(&detection)
    {
        return detection;
    }

    CartridgeDetection::default()
}

/// Auto-detects a Commodore cartridge profile from a headerless raw `.bin` or `.raw` byte slice.
///
/// Checks unambiguous `CBM80` (`$8000`), `A0CBM` (`$A000`), and `CBM` (`$8000`) headers first,
/// then applies conservative Ultimax detection for exact `2 KiB`, `4 KiB`, or `8 KiB` `ROMH`
/// images whose `$FFFC` `RESET` vector targets a valid non-`BRK` 6502 instruction before `$FFFA`.
pub fn detect_raw_binary(data: &[u8]) -> CartridgeDetection {
    if let Some(detection) = detect_cbm80(data, Addr(CBM80_ORIGIN)) {
        return detection;
    }

    if let Some(detection) = detect_a0cbm(data, Addr(A0CBM_ORIGIN)) {
        return detection;
    }

    if let Some(detection) = detect_cbm_header(data, Addr(CBM_LOW_ORIGIN), None) {
        return detection;
    }

    if let Some(detection) = detect_raw_ultimax(data) {
        return detection;
    }

    CartridgeDetection::default()
}

/// Detects an Ultimax `ROMH` vector table (`$FFFA-$FFFF`) when `origin + data.len() == $10000`.
///
/// Validates each decoded vector against `data[..data.len() - 6]` so vectors pointing
/// inside the hardware vector table itself (`$FFFA-$FFFF`) or instructions overlapping `$FFFA`
/// report `target_in_rom == false`.
/// Returns `None` if `data.len() < 6` or `data` does not terminate at `$FFFF`.
#[must_use]
pub fn detect_ultimax_at_origin(data: &[u8], origin: Addr) -> Option<CartridgeDetection> {
    if data.len() < HARDWARE_VECTOR_TABLE_LEN {
        return None;
    }
    let end_addr = usize::from(origin.0).checked_add(data.len())?;
    if end_addr != ADDRESS_SPACE_END {
        return None;
    }

    let (rom_body, vec_bytes) = data.split_at(data.len() - HARDWARE_VECTOR_TABLE_LEN);
    let &[nmi_lo, nmi_hi, rst_lo, rst_hi, irq_lo, irq_hi] = vec_bytes else {
        return None;
    };

    let nmi_addr = u16::from_le_bytes([nmi_lo, nmi_hi]);
    let reset_addr = u16::from_le_bytes([rst_lo, rst_hi]);
    let irq_addr = u16::from_le_bytes([irq_lo, irq_hi]);

    let nmi = Addr(nmi_addr);
    let reset = Addr(reset_addr);
    let irq = Addr(irq_addr);

    let vectors = vec![
        CartridgeVector {
            kind: CartridgeVectorKind::HardwareNmi,
            vector_addr: Addr(HARDWARE_NMI_ADDR),
            target: nmi,
            target_in_rom: is_plausible_6502_entry(rom_body, origin, nmi),
        },
        CartridgeVector {
            kind: CartridgeVectorKind::HardwareReset,
            vector_addr: Addr(HARDWARE_RESET_ADDR),
            target: reset,
            target_in_rom: is_plausible_6502_entry(rom_body, origin, reset),
        },
        CartridgeVector {
            kind: CartridgeVectorKind::HardwareIrq,
            vector_addr: Addr(HARDWARE_IRQ_ADDR),
            target: irq,
            target_in_rom: is_plausible_6502_entry(rom_body, origin, irq),
        },
    ];

    Some(CartridgeDetection {
        profile: ImportProfile::C64Ultimax,
        suggested_system: Some(System::C64),
        suggested_origin: Some(origin),
        entry_point: Some(reset),
        vectors,
        summary: Some(format!(
            "Ultimax: RESET=${reset_addr:04X} (NMI=${nmi_addr:04X}, IRQ=${irq_addr:04X})"
        )),
    })
}

/// Resolves origin, entry point, system, and diagnostic hint when switching [`ImportProfile`].
///
/// `baseline_system`, `baseline_origin`, and `baseline_entry` preserve the user's or loader's
/// prior values so switching back to [`ImportProfile::Standard`] restores them verbatim.
pub fn resolve_for_profile(
    data: &[u8],
    baseline_system: &System,
    baseline_origin: Addr,
    baseline_entry: Addr,
    target_profile: ImportProfile,
) -> ProfileResolution {
    match target_profile {
        ImportProfile::Standard => ProfileResolution {
            origin: baseline_origin,
            entry_point: baseline_entry,
            suggested_system: Some(baseline_system.clone()),
            hint: None,
        },
        ImportProfile::C64GenericCbm80 => resolve_pointer_magic_profile(
            data,
            &PointerMagicResolveSpec {
                origin: CBM80_ORIGIN,
                max_window_len: CBM80_MAX_WINDOW_LEN,
                window_size_label: "32 KiB",
                window_range_label: "$8000-$FFFF",
                magic_name: "CBM80",
                magic_addr_label: "$8004",
                detect_spec: cbm80_spec(),
            },
        ),
        ImportProfile::C64Ultimax => resolve_ultimax_profile(data),
        ImportProfile::Vic20A0Cbm => resolve_pointer_magic_profile(
            data,
            &PointerMagicResolveSpec {
                origin: A0CBM_ORIGIN,
                max_window_len: VIC20_A0CBM_MAX_WINDOW_LEN,
                window_size_label: "24 KiB",
                window_range_label: "$A000-$FFFF",
                magic_name: "A0CBM",
                magic_addr_label: "$A004",
                detect_spec: a0cbm_spec(),
            },
        ),
        ImportProfile::C128FunctionRom => resolve_c128_profile(data, baseline_origin),
        ImportProfile::Plus4Cartridge => resolve_plus4_profile(data, baseline_system),
    }
}

/// Configuration for pointer-magic cartridge header detection (`CBM80` and `A0CBM`).
struct PointerMagicSpec {
    magic: &'static [u8; 5],
    profile: ImportProfile,
    system: System,
    summary_prefix: &'static str,
    cold_kind: CartridgeVectorKind,
    warm_kind: CartridgeVectorKind,
}

/// Configuration for resolving [`ProfileResolution`] on pointer-magic cartridge profiles.
struct PointerMagicResolveSpec {
    origin: u16,
    max_window_len: usize,
    window_size_label: &'static str,
    window_range_label: &'static str,
    magic_name: &'static str,
    magic_addr_label: &'static str,
    detect_spec: PointerMagicSpec,
}

#[must_use]
const fn cbm80_spec() -> PointerMagicSpec {
    PointerMagicSpec {
        magic: CBM80_MAGIC,
        profile: ImportProfile::C64GenericCbm80,
        system: System::C64,
        summary_prefix: "CBM80",
        cold_kind: CartridgeVectorKind::Cbm80ColdStart,
        warm_kind: CartridgeVectorKind::Cbm80WarmStart,
    }
}

#[must_use]
const fn a0cbm_spec() -> PointerMagicSpec {
    PointerMagicSpec {
        magic: A0CBM_MAGIC,
        profile: ImportProfile::Vic20A0Cbm,
        system: System::Vic20,
        summary_prefix: "A0CBM",
        cold_kind: CartridgeVectorKind::A0CbmColdStart,
        warm_kind: CartridgeVectorKind::A0CbmWarmStart,
    }
}

/// Resolves [`ProfileResolution`] for pointer-magic cartridge profiles (`CBM80` / `A0CBM`).
fn resolve_pointer_magic_profile(data: &[u8], spec: &PointerMagicResolveSpec) -> ProfileResolution {
    let origin = Addr(spec.origin);
    let oversized = data.len() > spec.max_window_len;

    if let Some(detection) = detect_pointer_magic_header(data, origin, &spec.detect_spec) {
        let entry_point = detection.entry_point.unwrap_or(origin);
        let hint = if oversized {
            detection.summary.map(|summary| {
                format!(
                    "[!] Binary >{} exceeds {} ({summary})",
                    spec.window_size_label, spec.window_range_label
                )
            })
        } else {
            detection.summary
        };

        return ProfileResolution {
            origin,
            entry_point,
            suggested_system: Some(spec.detect_spec.system.clone()),
            hint,
        };
    }

    let hint = if oversized {
        format!(
            "[!] Binary >{} exceeds {}; no {} signature at {}",
            spec.window_size_label, spec.window_range_label, spec.magic_name, spec.magic_addr_label
        )
    } else {
        format!(
            "[!] No {} signature at {}",
            spec.magic_name, spec.magic_addr_label
        )
    };

    ProfileResolution {
        origin,
        entry_point: origin,
        suggested_system: Some(spec.detect_spec.system.clone()),
        hint: Some(hint),
    }
}

/// Resolves [`ProfileResolution`] for [`ImportProfile::C128FunctionRom`].
///
/// Preserves the `16 KiB` `$C000` `ROMH` window when `baseline_origin` is `$C000` or when a
/// `<= 16 KiB` ROM opens with `JMP` targeting `>= $C000`; otherwise defaults to `$8000` (`32 KiB`).
fn resolve_c128_profile(data: &[u8], baseline_origin: Addr) -> ProfileResolution {
    let use_high_origin = baseline_origin == Addr(CBM_HIGH_ORIGIN)
        || (data.len() <= CBM_HIGH_MAX_WINDOW_LEN
            && data.len() >= 3
            && data[0] == 0x4C
            && u16::from_le_bytes([data[1], data[2]]) >= CBM_HIGH_ORIGIN);

    let (origin, max_window_len, window_size_label, window_range_label) = if use_high_origin {
        (
            Addr(CBM_HIGH_ORIGIN),
            CBM_HIGH_MAX_WINDOW_LEN,
            "16 KiB",
            "$C000-$FFFF",
        )
    } else {
        (
            Addr(CBM_LOW_ORIGIN),
            CBM_LOW_MAX_WINDOW_LEN,
            "32 KiB",
            "$8000-$FFFF",
        )
    };

    resolve_cbm_profile(
        data,
        origin,
        max_window_len,
        window_size_label,
        window_range_label,
        &System::C128,
    )
}

/// Resolves [`ProfileResolution`] for [`ImportProfile::Plus4Cartridge`], preserving [`System::C16`].
///
/// C16 shares `Plus4` asset definitions and the `$8000` `"CBM"` cartridge layout, so retaining
/// [`System::C16`] keeps an explicit C16 project setting intact when reopening `ImportContextDialog`.
fn resolve_plus4_profile(data: &[u8], baseline_system: &System) -> ProfileResolution {
    let target_system = if baseline_system == &System::C16 {
        System::C16
    } else {
        System::Plus4
    };

    resolve_cbm_profile(
        data,
        Addr(CBM_LOW_ORIGIN),
        CBM_LOW_MAX_WINDOW_LEN,
        "32 KiB",
        "$8000-$FFFF",
        &target_system,
    )
}

/// Shared [`ProfileResolution`] builder for C128 and Plus/4 `"CBM"` header profiles.
fn resolve_cbm_profile(
    data: &[u8],
    origin: Addr,
    max_window_len: usize,
    window_size_label: &str,
    window_range_label: &str,
    target_system: &System,
) -> ProfileResolution {
    let oversized = data.len() > max_window_len;

    if let Some(detection) = detect_cbm_header(data, origin, Some(target_system)) {
        let entry_point = detection.entry_point.unwrap_or(origin);
        let hint = if oversized {
            detection.summary.map(|summary| {
                format!("[!] Binary >{window_size_label} exceeds {window_range_label} ({summary})")
            })
        } else {
            detection.summary
        };

        return ProfileResolution {
            origin,
            entry_point,
            suggested_system: Some(target_system.clone()),
            hint,
        };
    }

    let has_magic = data.len() >= CBM_HEADER_LEN && data.get(7..10) == Some(CBM_HEADER_MAGIC);
    let magic_addr = origin.0.wrapping_add(7);
    let hint = if oversized {
        let reason = if has_magic {
            format!("invalid CBM cold entry at ${:04X}", origin.0)
        } else {
            format!("no CBM signature at ${magic_addr:04X}")
        };
        format!("[!] Binary >{window_size_label} exceeds {window_range_label}; {reason}")
    } else if has_magic {
        format!("[!] Invalid CBM cold entry at ${:04X}", origin.0)
    } else {
        format!("[!] No CBM signature at ${magic_addr:04X}")
    };

    ProfileResolution {
        origin,
        entry_point: origin,
        suggested_system: Some(target_system.clone()),
        hint: Some(hint),
    }
}

/// Resolves [`ProfileResolution`] for [`ImportProfile::C64Ultimax`].
fn resolve_ultimax_profile(data: &[u8]) -> ProfileResolution {
    let default_origin = Addr(ULTIMAX_DEFAULT_ORIGIN);

    if data.len() < HARDWARE_VECTOR_TABLE_LEN {
        return ProfileResolution {
            origin: default_origin,
            entry_point: default_origin,
            suggested_system: Some(System::C64),
            hint: Some("[!] Binary <6 bytes cannot hold $FFFA-$FFFF Ultimax vectors".to_string()),
        };
    }

    if data.len() > ULTIMAX_MAX_ROMH_LEN {
        // 16 KiB raw cartridge dumps commonly pack ROML + ROMH; call out the upper 8 KiB hint.
        let hint = if data.len() == 0x4000 {
            "[!] Binary >8 KiB exceeds $E000-$FFFF Ultimax ROMH window (load ROMH view or upper 8 KiB)"
        } else {
            "[!] Binary >8 KiB exceeds $E000-$FFFF Ultimax ROMH window"
        };

        return ProfileResolution {
            origin: default_origin,
            entry_point: default_origin,
            suggested_system: Some(System::C64),
            hint: Some(hint.to_string()),
        };
    }

    let Ok(origin_u16) = u16::try_from(ADDRESS_SPACE_END - data.len()) else {
        return ProfileResolution {
            origin: default_origin,
            entry_point: default_origin,
            suggested_system: Some(System::C64),
            hint: Some("[!] Invalid Ultimax window size".to_string()),
        };
    };
    let origin = Addr(origin_u16);

    if let Some(detection) = detect_ultimax_at_origin(data, origin) {
        return ProfileResolution {
            origin,
            entry_point: detection.entry_point.unwrap_or(origin),
            suggested_system: Some(System::C64),
            hint: detection.summary,
        };
    }

    ProfileResolution {
        origin,
        entry_point: origin,
        suggested_system: Some(System::C64),
        hint: Some("[!] Could not read $FFFA-$FFFF Ultimax vectors".to_string()),
    }
}

/// Detects a PETSCII `"CBM80"` header at the beginning of `data`, using `origin` as base address.
#[must_use]
fn detect_cbm80(data: &[u8], origin: Addr) -> Option<CartridgeDetection> {
    detect_pointer_magic_header(data, origin, &cbm80_spec())
}

/// Detects a PETSCII `"A0CBM"` header at the beginning of `data`, using `origin` as base address.
#[must_use]
fn detect_a0cbm(data: &[u8], origin: Addr) -> Option<CartridgeDetection> {
    detect_pointer_magic_header(data, origin, &a0cbm_spec())
}

/// Shared detector for 9-byte pointer-magic headers (`CBM80` and `A0CBM`).
#[must_use]
fn detect_pointer_magic_header(
    data: &[u8],
    origin: Addr,
    spec: &PointerMagicSpec,
) -> Option<CartridgeDetection> {
    if data.len() < POINTER_MAGIC_HEADER_LEN
        || data.get(4..POINTER_MAGIC_HEADER_LEN) != Some(spec.magic)
    {
        return None;
    }

    let &[c_lo, c_hi, w_lo, w_hi] = data.get(0..4)? else {
        return None;
    };
    let cold_addr = u16::from_le_bytes([c_lo, c_hi]);
    let warm_addr = u16::from_le_bytes([w_lo, w_hi]);
    let cold = Addr(cold_addr);
    let warm = Addr(warm_addr);

    let vectors = vec![
        CartridgeVector {
            kind: spec.cold_kind,
            vector_addr: origin,
            target: cold,
            target_in_rom: is_plausible_6502_entry(data, origin, cold),
        },
        CartridgeVector {
            kind: spec.warm_kind,
            vector_addr: Addr(origin.0.wrapping_add(2)),
            target: warm,
            target_in_rom: is_plausible_6502_entry(data, origin, warm),
        },
    ];

    Some(CartridgeDetection {
        profile: spec.profile,
        suggested_system: Some(spec.system.clone()),
        suggested_origin: Some(origin),
        entry_point: Some(cold),
        vectors,
        summary: Some(format!(
            "{}: Cold=${cold_addr:04X}, Warm=${warm_addr:04X}",
            spec.summary_prefix
        )),
    })
}

/// Hardware register/ROM reference counts used to disambiguate C128 vs Plus/4 `"CBM"` cartridges.
struct HardwareRefScores {
    c128: usize,
    plus4: usize,
}

/// Scans `data[10..]` for legal 3-byte absolute instructions referencing C128 or Plus/4 hardware.
///
/// Scores C128 MMU/VDC/KERNAL addresses (`$FF00..=$FF04`, `$D500..=$D50B`, `$D600..=$D601`,
/// `$FF47..=$FF7D`) against Plus/4 TED addresses (`$FF06..=$FF1F`, `$FF3E..=$FF3F`), keeping
/// `$FF00..=$FF04` exclusive to C128 to prevent overlap ambiguity.
#[must_use]
fn score_c128_vs_plus4_hardware_refs(data: &[u8]) -> HardwareRefScores {
    let opcodes = cpu::opcodes();
    let mut scores = HardwareRefScores { c128: 0, plus4: 0 };
    let mut i = CBM_HEADER_LEN;

    while i + 2 < data.len() {
        let Some(opcode) = opcodes.get(usize::from(data[i])).and_then(Option::as_ref) else {
            i += 1;
            continue;
        };

        if opcode.illegal
            || opcode.size != 3
            || !matches!(
                opcode.mode,
                AddressingMode::Absolute | AddressingMode::AbsoluteX | AddressingMode::AbsoluteY
            )
        {
            i += 1;
            continue;
        }

        let target = u16::from_le_bytes([data[i + 1], data[i + 2]]);
        let is_c128 = matches!(
            target,
            0xFF00..=0xFF04 | 0xD500..=0xD50B | 0xD600..=0xD601 | 0xFF47..=0xFF7D
        );
        let is_plus4 = matches!(target, 0xFF06..=0xFF1F | 0xFF3E..=0xFF3F);

        if is_c128 {
            scores.c128 += 1;
            i += 3;
        } else if is_plus4 {
            scores.plus4 += 1;
            i += 3;
        } else {
            i += 1;
        }
    }

    scores
}

/// Returns `true` if `data[3..6]` forms a self-contained legal 6502 warm-start stub.
///
/// Steps legal, non-`BRK`, non-branching instructions starting at offset `3` and requires
/// execution to reach an unconditional terminal transfer (`JMP abs`, `JMP (ind)`, `RTS`, or `RTI`)
/// at or before offset `5` without crossing into offset `6`.
#[must_use]
pub(crate) fn is_safe_cbm_warm_stub(data: &[u8]) -> bool {
    if data.len() < 6 {
        return false;
    }

    // Commercial carts often place ASCII tags (e.g. `"BOP"`) or `$00 $00 $00` padding in `+$03..+$05`;
    // require legal non-branching instructions ending in `JMP`/`RTS`/`RTI` strictly inside `3..6`.
    let opcodes = cpu::opcodes();
    let mut offset = 3usize;
    while offset < 6 {
        let byte = data[offset];
        let Some(opcode) = opcodes.get(usize::from(byte)).and_then(Option::as_ref) else {
            return false;
        };
        if opcode.illegal || opcode.mnemonic == "BRK" || opcode.mode == AddressingMode::Relative {
            return false;
        }

        let end_offset = offset + usize::from(opcode.size);
        if end_offset > 6 {
            return false;
        }

        if matches!(byte, 0x4C | 0x6C | 0x60 | 0x40) {
            return true;
        }

        offset = end_offset;
    }

    false
}

/// Detects a C128 or Plus/4 `"CBM"` header (`$43 $42 $4D` at `+$07..+$09`) starting at `origin`.
///
/// Requires `data.len() >= 10` and a legal non-`BRK` entry instruction at `origin`.
/// Honors explicit `system_hint` (`C128`, `Plus4`, `C16`); when `None`, disambiguates via
/// hardware reference scoring and defaults ties to [`ImportProfile::C128FunctionRom`] with a
/// `"verify System"` prompt.
#[must_use]
fn detect_cbm_header(
    data: &[u8],
    origin: Addr,
    system_hint: Option<&System>,
) -> Option<CartridgeDetection> {
    if data.len() < CBM_HEADER_LEN || data.get(7..10) != Some(CBM_HEADER_MAGIC) {
        return None;
    }
    if !is_plausible_6502_entry(data, origin, origin) {
        return None;
    }

    let (profile, system, is_ambiguous_tie) = match system_hint {
        Some(System::C128) => (ImportProfile::C128FunctionRom, System::C128, false),
        Some(System::Plus4) => (ImportProfile::Plus4Cartridge, System::Plus4, false),
        Some(System::C16) => (ImportProfile::Plus4Cartridge, System::C16, false),
        Some(_) => return None,
        None => {
            let scores = score_c128_vs_plus4_hardware_refs(data);
            match scores.c128.cmp(&scores.plus4) {
                Ordering::Greater => (ImportProfile::C128FunctionRom, System::C128, false),
                Ordering::Less => (ImportProfile::Plus4Cartridge, System::Plus4, false),
                Ordering::Equal => (ImportProfile::C128FunctionRom, System::C128, true),
            }
        }
    };

    let mut vectors = Vec::new();
    let cold_target = if data[0] == 0x4C {
        Addr(u16::from_le_bytes([data[1], data[2]]))
    } else {
        origin
    };
    vectors.push(CartridgeVector {
        kind: CartridgeVectorKind::CbmColdEntry,
        vector_addr: origin,
        target: cold_target,
        target_in_rom: is_plausible_6502_entry(data, origin, cold_target),
    });

    if is_safe_cbm_warm_stub(data) {
        let warm_entry_addr = Addr(origin.0.wrapping_add(3));
        let (warm_target, warm_in_rom) = if data[3] == 0x4C {
            let target = Addr(u16::from_le_bytes([data[4], data[5]]));
            (target, is_plausible_6502_entry(data, origin, target))
        } else {
            (warm_entry_addr, true)
        };
        vectors.push(CartridgeVector {
            kind: CartridgeVectorKind::CbmWarmEntry,
            vector_addr: warm_entry_addr,
            target: warm_target,
            target_in_rom: warm_in_rom,
        });
    }

    let summary = if is_ambiguous_tie {
        "CBM header (C128/Plus4) — verify System".to_string()
    } else {
        let prefix = if profile == ImportProfile::Plus4Cartridge {
            "Plus/4 CBM"
        } else {
            "C128 CBM"
        };
        if data[0] == 0x4C {
            format!(
                "{prefix}: Entry=${:04X} (JMP ${:04X})",
                origin.0, cold_target.0
            )
        } else {
            format!("{prefix}: Entry=${:04X}", origin.0)
        }
    };

    Some(CartridgeDetection {
        profile,
        suggested_system: Some(system),
        suggested_origin: Some(origin),
        entry_point: Some(origin),
        vectors,
        summary: Some(summary),
    })
}

/// Returns `true` when `detection` contains a `HardwareReset` vector pointing into ROM code.
#[must_use]
fn has_valid_ultimax_reset(detection: &CartridgeDetection) -> bool {
    detection
        .vectors
        .iter()
        .find(|vec| vec.kind == CartridgeVectorKind::HardwareReset)
        .is_some_and(|vec| vec.target_in_rom)
}

/// Conservatively detects raw `2 KiB`, `4 KiB`, or `8 KiB` Ultimax `ROMH` dumps without magic bytes.
#[must_use]
fn detect_raw_ultimax(data: &[u8]) -> Option<CartridgeDetection> {
    let origin = match data.len() {
        0x0800 => Addr(0xF800),
        0x1000 => Addr(0xF000),
        0x2000 => Addr(0xE000),
        _ => return None,
    };

    let detection = detect_ultimax_at_origin(data, origin)?;
    // Raw binaries lack magic bytes, so require `$FFFC` RESET to land on valid ROM code
    // to prevent arbitrary 2/4/8 KiB data dumps from promoting to Ultimax.
    if !has_valid_ultimax_reset(&detection) {
        return None;
    }

    Some(detection)
}

/// Returns `true` if `target` lies inside `[origin .. origin + code_region.len())` and
/// starts with a documented, non-`BRK` 6502 instruction whose full bytes fit inside `code_region`.
///
/// Rejects `BRK` (`$00`) and illegal opcodes (`$FF`, `$02`, etc.) so `$00`-filled or
/// `$FF`-filled ROM padding does not pass entry-point plausibility checks.
#[must_use]
pub(crate) fn is_plausible_6502_entry(code_region: &[u8], origin: Addr, target: Addr) -> bool {
    let Some(offset_u16) = target.0.checked_sub(origin.0) else {
        return false;
    };
    let offset = usize::from(offset_u16);
    let Some(&opcode_byte) = code_region.get(offset) else {
        return false;
    };

    let opcodes = cpu::opcodes();
    let Some(opcode) = opcodes
        .get(usize::from(opcode_byte))
        .and_then(Option::as_ref)
    else {
        return false;
    };

    if opcode.illegal || opcode.mnemonic == "BRK" {
        return false;
    }

    let Some(end_offset) = offset.checked_add(usize::from(opcode.size)) else {
        return false;
    };
    end_offset <= code_region.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::Path;

    fn make_cbm80_rom(len: usize, cold: u16, warm: u16) -> Vec<u8> {
        let mut buf = vec![0xEA; len];
        let cold_bytes = cold.to_le_bytes();
        let warm_bytes = warm.to_le_bytes();
        buf[0] = cold_bytes[0];
        buf[1] = cold_bytes[1];
        buf[2] = warm_bytes[0];
        buf[3] = warm_bytes[1];
        buf[4..9].copy_from_slice(b"\xC3\xC2\xCD\x38\x30");
        buf
    }

    fn make_a0cbm_rom(len: usize, cold: u16, warm: u16) -> Vec<u8> {
        let mut buf = vec![0xEA; len];
        let cold_bytes = cold.to_le_bytes();
        let warm_bytes = warm.to_le_bytes();
        buf[0] = cold_bytes[0];
        buf[1] = cold_bytes[1];
        buf[2] = warm_bytes[0];
        buf[3] = warm_bytes[1];
        buf[4..9].copy_from_slice(A0CBM_MAGIC);
        buf
    }

    fn make_cbm_rom(len: usize, cold_bytes: [u8; 3], warm_bytes: [u8; 3], id: u8) -> Vec<u8> {
        let mut buf = vec![0xEA; len];
        buf[0..3].copy_from_slice(&cold_bytes);
        buf[3..6].copy_from_slice(&warm_bytes);
        buf[6] = id;
        buf[7..10].copy_from_slice(CBM_HEADER_MAGIC);
        buf
    }

    fn make_ultimax_rom(len: usize, nmi: u16, reset: u16, irq: u16) -> Vec<u8> {
        let mut buf = vec![0xEA; len];
        let vec_offset = len - HARDWARE_VECTOR_TABLE_LEN;
        buf[vec_offset..vec_offset + 2].copy_from_slice(&nmi.to_le_bytes());
        buf[vec_offset + 2..vec_offset + 4].copy_from_slice(&reset.to_le_bytes());
        buf[vec_offset + 4..vec_offset + 6].copy_from_slice(&irq.to_le_bytes());
        buf
    }

    #[test]
    fn import_profile_all_order_and_labels() {
        assert_eq!(
            ImportProfile::ALL,
            [
                ImportProfile::Standard,
                ImportProfile::C64GenericCbm80,
                ImportProfile::C64Ultimax,
                ImportProfile::Vic20A0Cbm,
                ImportProfile::C128FunctionRom,
                ImportProfile::Plus4Cartridge,
            ],
            "ImportProfile::ALL must match canonical order"
        );
        let expected_labels = [
            "Standard",
            "C64 Generic (CBM80)",
            "C64 Ultimax",
            "VIC-20 Cartridge (A0CBM)",
            "C128 Function ROM (CBM)",
            "Plus/4 Cartridge (CBM)",
        ];
        for (profile, expected) in ImportProfile::ALL.iter().zip(expected_labels.iter()) {
            assert_eq!(profile.label(), *expected, "label mismatch for {profile:?}");
        }
    }

    #[test]
    fn import_profile_has_magic_signature() {
        assert!(!ImportProfile::Standard.has_magic_signature());
        assert!(ImportProfile::C64GenericCbm80.has_magic_signature());
        assert!(!ImportProfile::C64Ultimax.has_magic_signature());
        assert!(ImportProfile::Vic20A0Cbm.has_magic_signature());
        assert!(ImportProfile::C128FunctionRom.has_magic_signature());
        assert!(ImportProfile::Plus4Cartridge.has_magic_signature());
    }

    #[test]
    fn import_profile_for_system_and_compatibility() {
        assert_eq!(
            ImportProfile::profiles_for_system(&System::C64),
            &[
                ImportProfile::Standard,
                ImportProfile::C64GenericCbm80,
                ImportProfile::C64Ultimax,
            ]
        );
        assert_eq!(
            ImportProfile::profiles_for_system(&System::Vic20),
            &[ImportProfile::Standard, ImportProfile::Vic20A0Cbm]
        );
        assert_eq!(
            ImportProfile::profiles_for_system(&System::C128),
            &[ImportProfile::Standard, ImportProfile::C128FunctionRom]
        );
        for plus4_sys in [System::Plus4, System::C16] {
            assert_eq!(
                ImportProfile::profiles_for_system(&plus4_sys),
                &[ImportProfile::Standard, ImportProfile::Plus4Cartridge],
                "profiles_for_system mismatch for {plus4_sys:?}"
            );
        }
        for non_cart_sys in [
            System::Pet20,
            System::Pet40,
            System::C1541,
            System::C1571,
            System::C1581,
            System::Custom("Other".into()),
        ] {
            assert_eq!(
                ImportProfile::profiles_for_system(&non_cart_sys),
                &[ImportProfile::Standard],
                "non-cartridge system {non_cart_sys:?} must only expose Standard"
            );
        }

        // Cross-system compatibility assertions
        assert!(ImportProfile::Standard.is_compatible_with_system(&System::Pet40));
        assert!(ImportProfile::C64GenericCbm80.is_compatible_with_system(&System::C64));
        assert!(!ImportProfile::C64GenericCbm80.is_compatible_with_system(&System::Vic20));
        assert!(ImportProfile::Vic20A0Cbm.is_compatible_with_system(&System::Vic20));
        assert!(!ImportProfile::Vic20A0Cbm.is_compatible_with_system(&System::C64));
        assert!(ImportProfile::C128FunctionRom.is_compatible_with_system(&System::C128));
        assert!(!ImportProfile::C128FunctionRom.is_compatible_with_system(&System::Plus4));
        assert!(ImportProfile::Plus4Cartridge.is_compatible_with_system(&System::Plus4));
        assert!(ImportProfile::Plus4Cartridge.is_compatible_with_system(&System::C16));
        assert!(!ImportProfile::Plus4Cartridge.is_compatible_with_system(&System::C128));
    }

    #[test]
    fn detect_cbm80_valid_with_in_rom_cold_and_warm() {
        let mut buf = make_cbm80_rom(64, 0x8010, 0x8020);
        // Legal LDA #$01 at $8010 (offset 0x10) and LDX #$02 at $8020 (offset 0x20).
        buf[0x10] = 0xA9;
        buf[0x11] = 0x01;
        buf[0x20] = 0xA2;
        buf[0x21] = 0x02;

        for (label, det) in [
            ("detect_at_origin", detect_at_origin(&buf, Addr(0x8000))),
            ("detect_raw_binary", detect_raw_binary(&buf)),
        ] {
            assert_eq!(
                det.profile,
                ImportProfile::C64GenericCbm80,
                "{label}: profile"
            );
            assert_eq!(det.suggested_system, Some(System::C64), "{label}: system");
            assert_eq!(det.suggested_origin, Some(Addr(0x8000)), "{label}: origin");
            assert_eq!(det.entry_point, Some(Addr(0x8010)), "{label}: entry");
            assert_eq!(
                det.summary.as_deref(),
                Some("CBM80: Cold=$8010, Warm=$8020"),
                "{label}: summary"
            );
            assert_eq!(
                det.vectors,
                vec![
                    CartridgeVector {
                        kind: CartridgeVectorKind::Cbm80ColdStart,
                        vector_addr: Addr(0x8000),
                        target: Addr(0x8010),
                        target_in_rom: true,
                    },
                    CartridgeVector {
                        kind: CartridgeVectorKind::Cbm80WarmStart,
                        vector_addr: Addr(0x8002),
                        target: Addr(0x8020),
                        target_in_rom: true,
                    },
                ],
                "{label}: vectors"
            );
        }
    }

    #[test]
    fn detect_cbm80_out_of_rom_trampoline_vectors() {
        let buf = make_cbm80_rom(64, 0x0400, 0xFCE2);

        for (label, det) in [
            ("detect_at_origin", detect_at_origin(&buf, Addr(0x8000))),
            ("detect_raw_binary", detect_raw_binary(&buf)),
        ] {
            assert_eq!(
                det.profile,
                ImportProfile::C64GenericCbm80,
                "{label}: profile"
            );
            assert_eq!(det.entry_point, Some(Addr(0x0400)), "{label}: entry");
            assert_eq!(det.vectors.len(), 2, "{label}: vector count");
            assert!(
                !det.vectors[0].target_in_rom,
                "{label}: RAM trampoline cold vector should have target_in_rom == false"
            );
            assert!(
                !det.vectors[1].target_in_rom,
                "{label}: KERNAL warm vector should have target_in_rom == false"
            );
        }
    }

    #[test]
    fn detect_cbm80_rejects_ascii_and_short_buffers() {
        let short_buf = [0x09, 0x80, 0x09, 0x80, 0xC3, 0xC2, 0xCD, 0x38];
        let mut ascii_buf = vec![0xEA; 32];
        ascii_buf[0..4].copy_from_slice(&[0x10, 0x80, 0x10, 0x80]);
        ascii_buf[4..9].copy_from_slice(b"CBM80");

        for (case_name, buf) in [
            ("short_8_bytes", &short_buf[..]),
            ("ascii_cbm80", &ascii_buf),
        ] {
            for (fn_name, det) in [
                ("detect_raw_binary", detect_raw_binary(buf)),
                ("detect_at_origin", detect_at_origin(buf, Addr(0x8000))),
            ] {
                assert_eq!(
                    det.profile,
                    ImportProfile::Standard,
                    "{case_name}/{fn_name}: expected Standard"
                );
                assert_eq!(det.suggested_system, None, "{case_name}/{fn_name}: system");
                assert_eq!(det.entry_point, None, "{case_name}/{fn_name}: entry");
                assert!(det.vectors.is_empty(), "{case_name}/{fn_name}: vectors");
            }
        }
    }

    #[test]
    fn detect_raw_binary_frogger_8k_fixture() {
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/6502/c64_frogger_8k.bin");
        let data = fs::read(&fixture).expect("read tests/6502/c64_frogger_8k.bin fixture");

        let det = detect_raw_binary(&data);
        assert_eq!(det.profile, ImportProfile::C64GenericCbm80);
        assert_eq!(det.suggested_system, Some(System::C64));
        assert_eq!(det.suggested_origin, Some(Addr(0x8000)));
        assert_eq!(det.entry_point, Some(Addr(0x8906)));
        assert_eq!(
            det.summary.as_deref(),
            Some("CBM80: Cold=$8906, Warm=$8906")
        );
        assert!(
            det.vectors[0].target_in_rom,
            "Frogger cold vector $8906 should be in ROM"
        );
    }

    #[test]
    fn detect_ultimax_at_origin_2k_4k_8k() {
        let cases = [
            (0x0800usize, Addr(0xF800), 0xF820u16, 0xF810u16, 0xF830u16),
            (0x1000usize, Addr(0xF000), 0xF020u16, 0xF010u16, 0xF030u16),
            (0x2000usize, Addr(0xE000), 0xE200u16, 0xE100u16, 0xE300u16),
        ];

        for (len, origin, nmi, reset, irq) in cases {
            let mut buf = make_ultimax_rom(len, nmi, reset, irq);
            buf[usize::from(nmi - origin.0)] = 0x40; // RTI
            buf[usize::from(reset - origin.0)] = 0x78; // SEI
            buf[usize::from(irq - origin.0)] = 0x40; // RTI

            let det = detect_ultimax_at_origin(&buf, origin)
                .expect("valid top-aligned Ultimax ROM should detect");
            assert_eq!(det.profile, ImportProfile::C64Ultimax, "origin={origin}");
            assert_eq!(det.suggested_system, Some(System::C64), "origin={origin}");
            assert_eq!(det.suggested_origin, Some(origin), "origin={origin}");
            assert_eq!(det.entry_point, Some(Addr(reset)), "origin={origin}");
            assert_eq!(
                det.vectors,
                vec![
                    CartridgeVector {
                        kind: CartridgeVectorKind::HardwareNmi,
                        vector_addr: Addr(0xFFFA),
                        target: Addr(nmi),
                        target_in_rom: true,
                    },
                    CartridgeVector {
                        kind: CartridgeVectorKind::HardwareReset,
                        vector_addr: Addr(0xFFFC),
                        target: Addr(reset),
                        target_in_rom: true,
                    },
                    CartridgeVector {
                        kind: CartridgeVectorKind::HardwareIrq,
                        vector_addr: Addr(0xFFFE),
                        target: Addr(irq),
                        target_in_rom: true,
                    },
                ],
                "vectors mismatch for origin={origin}"
            );
            assert_eq!(
                det.summary,
                Some(format!(
                    "Ultimax: RESET=${reset:04X} (NMI=${nmi:04X}, IRQ=${irq:04X})"
                )),
                "summary mismatch for origin={origin}"
            );
        }
    }

    #[test]
    fn detect_ultimax_at_origin_rejects_non_top_origin() {
        let buf_8k = make_ultimax_rom(0x2000, 0xE200, 0xE100, 0xE300);
        assert_eq!(
            detect_ultimax_at_origin(&buf_8k, Addr(0x8000)),
            None,
            "8 KiB at $8000 does not end at $10000"
        );

        let short_4 = [0x00, 0xE1, 0x00, 0xE2];
        assert_eq!(
            detect_ultimax_at_origin(&short_4, Addr(0xFFFC)),
            None,
            "4-byte buffer cannot hold 6-byte hardware vector table"
        );
    }

    #[test]
    fn detect_raw_ultimax_accepts_valid_2k_4k_8k_bins() {
        let cases = [
            (0x0800usize, Addr(0xF800), 0xF810u16, &[0x78u8][..]), // SEI
            (0x1000usize, Addr(0xF000), 0xF020u16, &[0xA9u8, 0x00][..]), // LDA #$00
            (0x2000usize, Addr(0xE000), 0xFFF9u16, &[0x78u8][..]), // 1-byte SEI right before $FFFA
        ];

        for (len, expected_origin, reset, code) in cases {
            let mut buf = make_ultimax_rom(len, 0x0000, reset, 0x0000);
            let offset = usize::from(reset - expected_origin.0);
            buf[offset..offset + code.len()].copy_from_slice(code);

            let det = detect_raw_binary(&buf);
            assert_eq!(
                det.profile,
                ImportProfile::C64Ultimax,
                "len={len:#x}, reset=${reset:04X}"
            );
            assert_eq!(det.suggested_system, Some(System::C64));
            assert_eq!(det.suggested_origin, Some(expected_origin));
            assert_eq!(det.entry_point, Some(Addr(reset)));
            assert!(
                det.vectors[1].target_in_rom,
                "RESET vector must report target_in_rom=true for len={len:#x}"
            );
        }
    }

    #[test]
    fn detect_raw_ultimax_rejects_false_positives() {
        // (1) Non-power-of-two / invalid sizes
        for bad_len in [100usize, 3072, 6144, 16384, 8194] {
            let mut buf = vec![0xEA; bad_len];
            if bad_len >= 6 {
                let vec_off = bad_len - 6;
                buf[vec_off + 2..vec_off + 4].copy_from_slice(&0xE100u16.to_le_bytes());
            }
            let det = detect_raw_binary(&buf);
            assert_eq!(
                det.profile,
                ImportProfile::Standard,
                "invalid size {bad_len} must not promote to Ultimax"
            );
            assert_eq!(det.suggested_system, None);
            assert_eq!(det.suggested_origin, None);
            assert_eq!(det.entry_point, None);
        }

        // (2) 8 KiB all-0x00 and all-0xFF
        for fill in [0x00u8, 0xFFu8] {
            let buf = vec![fill; 0x2000];
            let det = detect_raw_binary(&buf);
            assert_eq!(
                det.profile,
                ImportProfile::Standard,
                "all-0x{fill:02X} 8 KiB buffer must remain Standard"
            );
            assert_eq!(det.suggested_system, None);
            assert_eq!(det.suggested_origin, None);
            assert_eq!(det.entry_point, None);
        }

        // (3) RESET out of range
        for bad_reset in [0x0000u16, 0x1000, 0xDFFF, 0xFFFA, 0xFFFC, 0xFFFF] {
            let buf = make_ultimax_rom(0x2000, 0xE000, bad_reset, 0xE000);
            let det = detect_raw_binary(&buf);
            assert_eq!(
                det.profile,
                ImportProfile::Standard,
                "out-of-range RESET ${bad_reset:04X} must remain Standard"
            );
            assert_eq!(det.suggested_system, None);
            assert_eq!(det.suggested_origin, None);
            assert_eq!(det.entry_point, None);
        }

        // (4) RESET points to BRK (0x00)
        let mut brk_buf = make_ultimax_rom(0x2000, 0xE000, 0xE100, 0xE000);
        brk_buf[0x0100] = 0x00;
        let det_brk = detect_raw_binary(&brk_buf);
        assert_eq!(det_brk.profile, ImportProfile::Standard);
        assert_eq!(det_brk.suggested_origin, None);

        // (5) RESET points to illegal/unmapped opcode (0x02 KIL and 0xFF ISC)
        for bad_op in [0x02u8, 0xFFu8] {
            let mut ill_buf = make_ultimax_rom(0x2000, 0xE000, 0xE100, 0xE000);
            ill_buf[0x0100] = bad_op;
            let det_ill = detect_raw_binary(&ill_buf);
            assert_eq!(
                det_ill.profile,
                ImportProfile::Standard,
                "illegal opcode ${bad_op:02X} at RESET must remain Standard"
            );
            assert_eq!(det_ill.entry_point, None);
        }

        // (6) Multi-byte instructions overlapping $FFFA
        let mut jmp_overlap = make_ultimax_rom(0x2000, 0xE000, 0xFFF8, 0xE000);
        jmp_overlap[0x1FF8..0x1FFB].copy_from_slice(&[0x4C, 0x00, 0xE0]); // JMP $E000 overlaps $FFFA
        let det_jmp = detect_raw_binary(&jmp_overlap);
        assert_eq!(
            det_jmp.profile,
            ImportProfile::Standard,
            "JMP at $FFF8 overlapping $FFFA must be rejected"
        );

        let mut lda_overlap = make_ultimax_rom(0x2000, 0xE000, 0xFFF9, 0xE000);
        lda_overlap[0x1FF9] = 0xA9; // LDA #$00 overlaps $FFFA
        lda_overlap[0x1FFA] = 0x00;
        let det_lda = detect_raw_binary(&lda_overlap);
        assert_eq!(
            det_lda.profile,
            ImportProfile::Standard,
            "LDA #imm at $FFF9 overlapping $FFFA must be rejected"
        );
    }

    #[test]
    fn detect_raw_binary_vic20_omega_race_no_false_positive() {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/6502/vic20_omega_race_cart_generic_a000.crt");
        let data = fs::read(&fixture)
            .expect("read tests/6502/vic20_omega_race_cart_generic_a000.crt fixture");

        let det = detect_raw_binary(&data);
        assert_eq!(det.profile, ImportProfile::Standard);
        assert_eq!(det.suggested_system, None);
        assert_eq!(det.suggested_origin, None);
        assert_eq!(det.entry_point, None);
    }

    #[test]
    fn resolve_for_profile_restores_baseline_on_standard() {
        let buf = make_ultimax_rom(0x2000, 0xE200, 0xE100, 0xE300);
        let baseline_sys = System::Vic20;
        let baseline_origin = Addr(0xA000);
        let baseline_entry = Addr(0xA010);

        let cbm_res = resolve_for_profile(
            &buf,
            &baseline_sys,
            baseline_origin,
            baseline_entry,
            ImportProfile::C64GenericCbm80,
        );
        assert_eq!(cbm_res.origin, Addr(0x8000));
        assert_eq!(cbm_res.suggested_system, Some(System::C64));

        let ult_res = resolve_for_profile(
            &buf,
            &baseline_sys,
            baseline_origin,
            baseline_entry,
            ImportProfile::C64Ultimax,
        );
        assert_eq!(ult_res.origin, Addr(0xE000));
        assert_eq!(ult_res.entry_point, Addr(0xE100));

        let std_res = resolve_for_profile(
            &buf,
            &baseline_sys,
            baseline_origin,
            baseline_entry,
            ImportProfile::Standard,
        );
        assert_eq!(std_res.origin, baseline_origin);
        assert_eq!(std_res.entry_point, baseline_entry);
        assert_eq!(std_res.suggested_system, Some(System::Vic20));
        assert_eq!(std_res.hint, None);
    }

    #[test]
    fn resolve_for_profile_cbm80_present_missing_and_oversized() {
        // (a) 8 KiB with CBM80
        let with_magic = make_cbm80_rom(0x2000, 0x8123, 0x8456);
        let res_a = resolve_for_profile(
            &with_magic,
            &System::C64,
            Addr(0x0000),
            Addr(0x0000),
            ImportProfile::C64GenericCbm80,
        );
        assert_eq!(res_a.origin, Addr(0x8000));
        assert_eq!(res_a.entry_point, Addr(0x8123));
        assert_eq!(res_a.suggested_system, Some(System::C64));
        assert_eq!(res_a.hint.as_deref(), Some("CBM80: Cold=$8123, Warm=$8456"));

        // (b) 8 KiB without CBM80
        let without_magic = vec![0xEA; 0x2000];
        let res_b = resolve_for_profile(
            &without_magic,
            &System::C64,
            Addr(0x0000),
            Addr(0x0000),
            ImportProfile::C64GenericCbm80,
        );
        assert_eq!(res_b.origin, Addr(0x8000));
        assert_eq!(res_b.entry_point, Addr(0x8000));
        assert_eq!(
            res_b.hint.as_deref(),
            Some("[!] No CBM80 signature at $8004")
        );

        // (c) 40 KiB (0xA000 bytes > 0x8000 from $8000)
        let oversized = make_cbm80_rom(0xA000, 0x8100, 0x8200);
        let res_c = resolve_for_profile(
            &oversized,
            &System::C64,
            Addr(0x0000),
            Addr(0x0000),
            ImportProfile::C64GenericCbm80,
        );
        assert_eq!(res_c.origin, Addr(0x8000));
        assert_eq!(res_c.entry_point, Addr(0x8100));
        let hint_c = res_c
            .hint
            .as_deref()
            .expect("oversized CBM80 should emit warning hint");
        assert!(
            hint_c.starts_with("[!]"),
            "oversized CBM80 hint must warn with [!], got {hint_c}"
        );
    }

    #[test]
    fn resolve_for_profile_ultimax_sizes_and_over_8k_warning() {
        // (a) 2K / 4K / 8K buffers
        for (len, expected_origin) in [
            (0x0800usize, Addr(0xF800)),
            (0x1000usize, Addr(0xF000)),
            (0x2000usize, Addr(0xE000)),
        ] {
            let buf = make_ultimax_rom(len, 0xFE00, 0xFD00, 0xFF00);
            let res = resolve_for_profile(
                &buf,
                &System::C64,
                Addr(0x0000),
                Addr(0x0000),
                ImportProfile::C64Ultimax,
            );
            assert_eq!(res.origin, expected_origin, "len={len:#x}");
            assert_eq!(res.entry_point, Addr(0xFD00), "len={len:#x}");
            assert_eq!(res.suggested_system, Some(System::C64));
            assert_eq!(
                res.hint.as_deref(),
                Some("Ultimax: RESET=$FD00 (NMI=$FE00, IRQ=$FF00)"),
                "len={len:#x}"
            );
        }

        // (b) 100-byte buffer (>= 6, <= 8K) -> $FF9C
        let buf_100 = make_ultimax_rom(100, 0xFFA0, 0xFFB0, 0xFFC0);
        let res_100 = resolve_for_profile(
            &buf_100,
            &System::C64,
            Addr(0x0000),
            Addr(0x0000),
            ImportProfile::C64Ultimax,
        );
        assert_eq!(res_100.origin, Addr(0xFF9C));
        assert_eq!(res_100.entry_point, Addr(0xFFB0));
        assert_eq!(
            res_100.hint.as_deref(),
            Some("Ultimax: RESET=$FFB0 (NMI=$FFA0, IRQ=$FFC0)")
        );

        // (c) 4-byte buffer (< 6) -> safe handling without underflow/panic
        let buf_4 = [0x01u8, 0x02, 0x03, 0x04];
        let res_4 = resolve_for_profile(
            &buf_4,
            &System::C64,
            Addr(0x0000),
            Addr(0x0000),
            ImportProfile::C64Ultimax,
        );
        assert_eq!(res_4.origin, Addr(0xE000));
        assert_eq!(res_4.entry_point, Addr(0xE000));
        assert!(
            res_4.hint.as_deref().is_some_and(|h| h.starts_with("[!]")),
            "4-byte buffer should produce [!] warning hint"
        );

        // (d) 16 KiB (0x4000) and 12 KiB (0x3000) buffers (> 8 KiB)
        for large_len in [0x4000usize, 0x3000usize] {
            let large = make_ultimax_rom(large_len, 0xE200, 0xE100, 0xE300);
            let res_large = resolve_for_profile(
                &large,
                &System::C64,
                Addr(0x0000),
                Addr(0x0000),
                ImportProfile::C64Ultimax,
            );
            assert_eq!(
                res_large.origin,
                Addr(0xE000),
                "large_len={large_len:#x} must clamp origin to $E000"
            );
            let hint = res_large
                .hint
                .as_deref()
                .expect("oversized Ultimax should emit warning hint");
            assert!(
                hint.contains("[!]") && hint.contains("$E000-$FFFF"),
                "hint for large_len={large_len:#x} must warn about $E000-$FFFF window, got {hint}"
            );
        }
    }

    #[test]
    fn detect_a0cbm_valid_across_entry_points() {
        let mut buf = make_a0cbm_rom(64, 0xA010, 0xA020);
        buf[0x10] = 0xA9;
        buf[0x11] = 0x01;
        buf[0x20] = 0xA2;
        buf[0x21] = 0x02;

        for (label, det) in [
            ("detect_at_origin", detect_at_origin(&buf, Addr(0xA000))),
            (
                "detect_at_origin_for_system",
                detect_at_origin_for_system(&buf, Addr(0xA000), Some(&System::Vic20)),
            ),
            (
                "detect_prg_cartridge",
                detect_prg_cartridge(&buf, Addr(0xA000)),
            ),
            ("detect_raw_binary", detect_raw_binary(&buf)),
        ] {
            assert_eq!(det.profile, ImportProfile::Vic20A0Cbm, "{label}: profile");
            assert_eq!(det.suggested_system, Some(System::Vic20), "{label}: system");
            assert_eq!(det.suggested_origin, Some(Addr(0xA000)), "{label}: origin");
            assert_eq!(det.entry_point, Some(Addr(0xA010)), "{label}: entry");
            assert_eq!(
                det.summary.as_deref(),
                Some("A0CBM: Cold=$A010, Warm=$A020"),
                "{label}: summary"
            );
            assert_eq!(
                det.vectors,
                vec![
                    CartridgeVector {
                        kind: CartridgeVectorKind::A0CbmColdStart,
                        vector_addr: Addr(0xA000),
                        target: Addr(0xA010),
                        target_in_rom: true,
                    },
                    CartridgeVector {
                        kind: CartridgeVectorKind::A0CbmWarmStart,
                        vector_addr: Addr(0xA002),
                        target: Addr(0xA020),
                        target_in_rom: true,
                    },
                ],
                "{label}: vectors"
            );
        }
    }

    #[test]
    fn detect_a0cbm_omega_race_stripped_prg_fixture() {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/6502/vic20_omega_race_cart_generic_a000.crt");
        let data = fs::read(&fixture)
            .expect("read tests/6502/vic20_omega_race_cart_generic_a000.crt fixture");
        assert_eq!(
            &data[0..2],
            &[0x00, 0xA0],
            "fixture starts with $A000 PRG header"
        );

        let payload = &data[2..];
        for (label, det) in [
            (
                "detect_prg_cartridge",
                detect_prg_cartridge(payload, Addr(0xA000)),
            ),
            ("detect_raw_binary", detect_raw_binary(payload)),
        ] {
            assert_eq!(det.profile, ImportProfile::Vic20A0Cbm, "{label}: profile");
            assert_eq!(det.suggested_system, Some(System::Vic20), "{label}: system");
            assert_eq!(det.suggested_origin, Some(Addr(0xA000)), "{label}: origin");
            assert_eq!(det.entry_point, Some(Addr(0xA009)), "{label}: entry");
            assert_eq!(
                det.summary.as_deref(),
                Some("A0CBM: Cold=$A009, Warm=$B48D"),
                "{label}: summary"
            );
            assert_eq!(det.vectors.len(), 2, "{label}: vector count");
            assert!(det.vectors[0].target_in_rom, "{label}: Cold=$A009 in ROM");
            assert!(det.vectors[1].target_in_rom, "{label}: Warm=$B48D in ROM");
        }
    }

    #[test]
    fn detect_a0cbm_negative_and_system_guards() {
        let mut ascii_buf = vec![0xEA; 32];
        ascii_buf[0..4].copy_from_slice(&[0x09, 0xA0, 0x09, 0xA0]);
        ascii_buf[4..9].copy_from_slice(b"A0CBM");

        let valid_a0cbm = make_a0cbm_rom(32, 0xA009, 0xA010);
        let valid_cbm80 = make_cbm80_rom(32, 0x8009, 0x8010);
        let short_a0cbm = valid_a0cbm[..8].to_vec();

        // Unshifted ASCII, short buffer, wrong origins, and mismatched system hints must stay Standard.
        let negative_cases = [
            ("ascii_a0cbm", detect_at_origin(&ascii_buf, Addr(0xA000))),
            (
                "short_8_bytes",
                detect_at_origin(&short_a0cbm, Addr(0xA000)),
            ),
            (
                "a0cbm_at_8000",
                detect_at_origin(&valid_a0cbm, Addr(0x8000)),
            ),
            (
                "cbm80_at_a000",
                detect_at_origin(&valid_cbm80, Addr(0xA000)),
            ),
            (
                "a0cbm_with_c64_hint",
                detect_at_origin_for_system(&valid_a0cbm, Addr(0xA000), Some(&System::C64)),
            ),
            (
                "cbm80_with_vic20_hint",
                detect_at_origin_for_system(&valid_cbm80, Addr(0x8000), Some(&System::Vic20)),
            ),
        ];

        for (case_name, det) in negative_cases {
            assert_eq!(
                det.profile,
                ImportProfile::Standard,
                "{case_name} must remain Standard"
            );
            assert_eq!(det.suggested_system, None, "{case_name}: system");
            assert_eq!(det.entry_point, None, "{case_name}: entry");
        }
    }

    #[test]
    fn resolve_for_profile_vic20_a0cbm_valid_missing_and_oversized() {
        let valid = make_a0cbm_rom(0x2000, 0xA009, 0xB48D);
        let res_valid = resolve_for_profile(
            &valid,
            &System::C64,
            Addr(0x0000),
            Addr(0x0000),
            ImportProfile::Vic20A0Cbm,
        );
        assert_eq!(res_valid.origin, Addr(0xA000));
        assert_eq!(res_valid.entry_point, Addr(0xA009));
        assert_eq!(res_valid.suggested_system, Some(System::Vic20));
        assert_eq!(
            res_valid.hint.as_deref(),
            Some("A0CBM: Cold=$A009, Warm=$B48D")
        );

        let no_magic = vec![0xEA; 0x2000];
        let res_missing = resolve_for_profile(
            &no_magic,
            &System::Vic20,
            Addr(0xA000),
            Addr(0xA000),
            ImportProfile::Vic20A0Cbm,
        );
        assert_eq!(res_missing.origin, Addr(0xA000));
        assert_eq!(res_missing.entry_point, Addr(0xA000));
        assert_eq!(
            res_missing.hint.as_deref(),
            Some("[!] No A0CBM signature at $A004")
        );

        let oversized = make_a0cbm_rom(0x7000, 0xA009, 0xB48D);
        let res_oversized = resolve_for_profile(
            &oversized,
            &System::Vic20,
            Addr(0xA000),
            Addr(0xA000),
            ImportProfile::Vic20A0Cbm,
        );
        let hint = res_oversized
            .hint
            .as_deref()
            .expect("oversized VIC-20 binary must emit warning hint");
        assert!(
            hint.starts_with("[!]") && hint.contains("$A000-$FFFF"),
            "expected >24 KiB window warning, got {hint}"
        );
    }

    #[test]
    fn is_safe_cbm_warm_stub_cases() {
        let accepted: &[(&str, &[u8])] = &[
            (
                "jmp_abs",
                &[0x4C, 0x0A, 0x80, 0x4C, 0xF4, 0x80, 0x01, 0x43, 0x42, 0x4D],
            ),
            (
                "rts_nop_nop",
                &[0x4C, 0x0A, 0x80, 0x60, 0xEA, 0xEA, 0x01, 0x43, 0x42, 0x4D],
            ),
            (
                "rti_trailing_brk",
                &[0x4C, 0x0A, 0x80, 0x40, 0x00, 0x00, 0x01, 0x43, 0x42, 0x4D],
            ),
            (
                "nop_rts_nop",
                &[0x4C, 0x0A, 0x80, 0xEA, 0x60, 0xEA, 0x01, 0x43, 0x42, 0x4D],
            ),
            (
                "jmp_ind",
                &[0x4C, 0x0A, 0x80, 0x6C, 0x00, 0x81, 0x01, 0x43, 0x42, 0x4D],
            ),
            (
                "nop_nop_rts",
                &[0x4C, 0x0A, 0x80, 0xEA, 0xEA, 0x60, 0x01, 0x43, 0x42, 0x4D],
            ),
        ];
        for (name, bytes) in accepted {
            assert!(
                is_safe_cbm_warm_stub(bytes),
                "case {name} should be accepted as safe CBM warm stub"
            );
        }

        let rejected: &[(&str, &[u8])] = &[
            (
                "all_brk",
                &[0x4C, 0x0A, 0x80, 0x00, 0x00, 0x00, 0x01, 0x43, 0x42, 0x4D],
            ),
            (
                "ascii_bop",
                &[0x4C, 0x0A, 0x80, 0x42, 0x4F, 0x50, 0x02, 0x43, 0x42, 0x4D],
            ),
            (
                "illegal_d2",
                &[0x4C, 0x0A, 0x80, 0xD2, 0xD7, 0xD7, 0x01, 0x43, 0x42, 0x4D],
            ),
            (
                "nop_fallthrough",
                &[0x4C, 0x0A, 0x80, 0xEA, 0xEA, 0xEA, 0x01, 0x43, 0x42, 0x4D],
            ),
            (
                "crosses_into_id_byte",
                &[0x4C, 0x0A, 0x80, 0xEA, 0x4C, 0x00, 0x81, 0x43, 0x42, 0x4D],
            ),
            ("truncated_5_bytes", &[0x4C, 0x0A, 0x80, 0x60, 0xEA]),
        ];
        for (name, bytes) in rejected {
            assert!(
                !is_safe_cbm_warm_stub(bytes),
                "case {name} must be rejected as unsafe CBM warm stub"
            );
        }
    }

    #[test]
    fn detect_cbm_header_valid_and_invalid_cases() {
        // (1) Valid $8000 JMP cold + safe JMP warm
        let rom_8000 = make_cbm_rom(64, [0x4C, 0x10, 0x80], [0x4C, 0x20, 0x80], 0x01);
        let det_8000 = detect_at_origin_for_system(&rom_8000, Addr(0x8000), Some(&System::C128));
        assert_eq!(det_8000.profile, ImportProfile::C128FunctionRom);
        assert_eq!(det_8000.suggested_system, Some(System::C128));
        assert_eq!(det_8000.suggested_origin, Some(Addr(0x8000)));
        assert_eq!(det_8000.entry_point, Some(Addr(0x8000)));
        assert_eq!(
            det_8000.vectors,
            vec![
                CartridgeVector {
                    kind: CartridgeVectorKind::CbmColdEntry,
                    vector_addr: Addr(0x8000),
                    target: Addr(0x8010),
                    target_in_rom: true,
                },
                CartridgeVector {
                    kind: CartridgeVectorKind::CbmWarmEntry,
                    vector_addr: Addr(0x8003),
                    target: Addr(0x8020),
                    target_in_rom: true,
                },
            ]
        );

        // (2) Valid $C000 JMP cold + unsafe "BOP" warm slot omits CbmWarmEntry
        let rom_c000 = make_cbm_rom(64, [0x4C, 0x10, 0xC0], *b"BOP", 0x02);
        let det_c000 = detect_at_origin_for_system(&rom_c000, Addr(0xC000), Some(&System::C128));
        assert_eq!(det_c000.profile, ImportProfile::C128FunctionRom);
        assert_eq!(det_c000.suggested_origin, Some(Addr(0xC000)));
        assert_eq!(det_c000.entry_point, Some(Addr(0xC000)));
        assert_eq!(
            det_c000.vectors.len(),
            1,
            "unsafe warm slot must not emit CbmWarmEntry"
        );
        assert_eq!(det_c000.vectors[0].kind, CartridgeVectorKind::CbmColdEntry);
        assert_eq!(det_c000.vectors[0].target, Addr(0xC010));

        // (3) Valid JSR $800A cold entry at +$00 sets entry_point = Some(origin)
        let rom_jsr = make_cbm_rom(64, [0x20, 0x0A, 0x80], [0x60, 0xEA, 0xEA], 0x01);
        let det_jsr = detect_at_origin_for_system(&rom_jsr, Addr(0x8000), Some(&System::Plus4));
        assert_eq!(det_jsr.profile, ImportProfile::Plus4Cartridge);
        assert_eq!(det_jsr.suggested_system, Some(System::Plus4));
        assert_eq!(det_jsr.entry_point, Some(Addr(0x8000)));
        assert_eq!(det_jsr.vectors.len(), 2);

        // (4) Negative cases: < 10 bytes, shifted PETSCII CBM ($C3 $C2 $CD), BRK/JAM at +$00
        let short_9 = &rom_8000[..9];
        let mut shifted_cbm = rom_8000.clone();
        shifted_cbm[7..10].copy_from_slice(b"\xC3\xC2\xCD");
        let brk_entry = make_cbm_rom(64, [0x00, 0x0A, 0x80], [0x60, 0xEA, 0xEA], 0x01);
        let jam_entry = make_cbm_rom(64, [0x42, 0x0A, 0x80], [0x60, 0xEA, 0xEA], 0x01);

        for (case_name, buf) in [
            ("short_9_bytes", short_9),
            ("shifted_petscii_cbm", &shifted_cbm[..]),
            ("brk_cold_entry", &brk_entry[..]),
            ("jam_cold_entry", &jam_entry[..]),
        ] {
            let det = detect_at_origin(buf, Addr(0x8000));
            assert_eq!(
                det.profile,
                ImportProfile::Standard,
                "{case_name} must remain Standard"
            );
        }
    }

    #[test]
    fn detect_cbm_c128_vs_plus4_disambiguation() {
        let base_rom = make_cbm_rom(64, [0x4C, 0x10, 0x80], [0x60, 0xEA, 0xEA], 0x01);

        // Explicit hints override hardware scoring
        let c16_det = detect_at_origin_for_system(&base_rom, Addr(0x8000), Some(&System::C16));
        assert_eq!(c16_det.profile, ImportProfile::Plus4Cartridge);
        assert_eq!(c16_det.suggested_system, Some(System::C16));

        let c128_det = detect_at_origin_for_system(&base_rom, Addr(0x8000), Some(&System::C128));
        assert_eq!(c128_det.profile, ImportProfile::C128FunctionRom);
        assert_eq!(c128_det.suggested_system, Some(System::C128));

        // C128 hardware references ($FF00, $D500, $D600, $FF47)
        for (addr, label) in [
            (0xFF00u16, "MMU_CR_FF00"),
            (0xD500u16, "MMU_D500"),
            (0xD600u16, "VDC_D600"),
            (0xFF47u16, "C128_KERNAL_FF47"),
        ] {
            let mut rom = base_rom.clone();
            let [lo, hi] = addr.to_le_bytes();
            rom[0x10..0x13].copy_from_slice(&[0x8D, lo, hi]); // STA $nnnn
            let det = detect_at_origin(&rom, Addr(0x8000));
            assert_eq!(
                det.profile,
                ImportProfile::C128FunctionRom,
                "{label} must disambiguate to C128FunctionRom"
            );
            assert_eq!(det.suggested_system, Some(System::C128));
        }

        // Plus/4 TED hardware references ($FF19, $FF3E, $FF3F)
        for (addr, label) in [
            (0xFF19u16, "TED_BORDER_FF19"),
            (0xFF3Eu16, "TED_ROM_FF3E"),
            (0xFF3Fu16, "TED_RAM_FF3F"),
        ] {
            let mut rom = base_rom.clone();
            let [lo, hi] = addr.to_le_bytes();
            rom[0x10..0x13].copy_from_slice(&[0x8D, lo, hi]); // STA $nnnn
            let det = detect_at_origin(&rom, Addr(0x8000));
            assert_eq!(
                det.profile,
                ImportProfile::Plus4Cartridge,
                "{label} must disambiguate to Plus4Cartridge"
            );
            assert_eq!(det.suggested_system, Some(System::Plus4));
        }

        // Guard: $FF00..=$FF05 must NEVER score for Plus/4 ($FF00..=$FF04 is C128 MMU; $FF05 is neutral)
        let mut ff05_rom = base_rom.clone();
        ff05_rom[0x10..0x13].copy_from_slice(&[0xAD, 0x05, 0xFF]); // LDA $FF05
        let det_ff05 = detect_at_origin(&ff05_rom, Addr(0x8000));
        assert_eq!(det_ff05.profile, ImportProfile::C128FunctionRom);
        assert!(
            det_ff05
                .summary
                .as_deref()
                .is_some_and(|s| s.contains("verify System")),
            "$FF05 must remain a tie with verify System hint, got {:?}",
            det_ff05.summary
        );

        // Tie (zero hardware refs) defaults to C128FunctionRom with explicit verify System hint
        let det_tie = detect_raw_binary(&base_rom);
        assert_eq!(det_tie.profile, ImportProfile::C128FunctionRom);
        assert_eq!(det_tie.suggested_system, Some(System::C128));
        assert_eq!(
            det_tie.summary.as_deref(),
            Some("CBM header (C128/Plus4) — verify System")
        );
    }

    #[test]
    fn detect_at_origin_c128_romh_c000_does_not_false_trigger_ultimax() {
        let mut plain_romh = vec![0xEA; 0x4000];
        let vec_off = plain_romh.len() - HARDWARE_VECTOR_TABLE_LEN;
        plain_romh[vec_off..].copy_from_slice(&[0x00, 0xC1, 0x00, 0xC2, 0x00, 0xC3]);

        let det_plain = detect_at_origin_for_system(&plain_romh, Addr(0xC000), Some(&System::C128));
        assert_eq!(
            det_plain.profile,
            ImportProfile::Standard,
            "16 KiB C128 ROMH without CBM header must not false-trigger C64Ultimax"
        );
        assert_eq!(det_plain.entry_point, None);

        let mut cbm_romh = make_cbm_rom(0x4000, [0x4C, 0x10, 0xC0], [0x60, 0xEA, 0xEA], 0x01);
        cbm_romh[vec_off..].copy_from_slice(&[0x00, 0xC1, 0x00, 0xC2, 0x00, 0xC3]);
        let det_cbm = detect_at_origin_for_system(&cbm_romh, Addr(0xC000), Some(&System::C128));
        assert_eq!(det_cbm.profile, ImportProfile::C128FunctionRom);
        assert_eq!(det_cbm.suggested_origin, Some(Addr(0xC000)));
        assert_eq!(det_cbm.entry_point, Some(Addr(0xC000)));
    }

    #[test]
    fn resolve_for_profile_c128_and_plus4_preservation_and_bounds() {
        // (1) C128FunctionRom preserves $C000 baseline_origin and 16 KiB window cap
        let rom_16k_c000 = make_cbm_rom(0x4000, [0x4C, 0x10, 0xC0], [0x60, 0xEA, 0xEA], 0x01);
        let res_c000 = resolve_for_profile(
            &rom_16k_c000,
            &System::C128,
            Addr(0xC000),
            Addr(0xC000),
            ImportProfile::C128FunctionRom,
        );
        assert_eq!(res_c000.origin, Addr(0xC000));
        assert_eq!(res_c000.entry_point, Addr(0xC000));
        assert_eq!(res_c000.suggested_system, Some(System::C128));
        assert!(
            res_c000
                .hint
                .as_deref()
                .is_some_and(|h| h.contains("$C000") && !h.starts_with("[!]")),
            "16 KiB C128 ROMH should resolve cleanly at $C000, got {:?}",
            res_c000.hint
        );

        // <= 16 KiB raw ROM with JMP >= $C000 selects $C000 even when baseline_origin is $0000
        let res_inferred_c000 = resolve_for_profile(
            &rom_16k_c000,
            &System::C64,
            Addr(0x0000),
            Addr(0x0000),
            ImportProfile::C128FunctionRom,
        );
        assert_eq!(res_inferred_c000.origin, Addr(0xC000));

        // > 16 KiB with baseline_origin == $C000 warns on $C000-$FFFF window
        let oversized_c000 = make_cbm_rom(0x5000, [0x4C, 0x10, 0xC0], [0x60, 0xEA, 0xEA], 0x01);
        let res_over_c000 = resolve_for_profile(
            &oversized_c000,
            &System::C128,
            Addr(0xC000),
            Addr(0xC000),
            ImportProfile::C128FunctionRom,
        );
        assert_eq!(res_over_c000.origin, Addr(0xC000));
        assert!(
            res_over_c000
                .hint
                .as_deref()
                .is_some_and(|h| h.starts_with("[!]") && h.contains("$C000-$FFFF")),
            "oversized $C000 ROM must warn on $C000-$FFFF, got {:?}",
            res_over_c000.hint
        );

        // 32 KiB C128 ROML+ROMH resolves to $8000 with 32 KiB window
        let rom_32k_8000 = make_cbm_rom(0x8000, [0x4C, 0x10, 0x80], [0x60, 0xEA, 0xEA], 0x01);
        let res_32k = resolve_for_profile(
            &rom_32k_8000,
            &System::C128,
            Addr(0x8000),
            Addr(0x8000),
            ImportProfile::C128FunctionRom,
        );
        assert_eq!(res_32k.origin, Addr(0x8000));
        assert!(
            res_32k
                .hint
                .as_deref()
                .is_some_and(|h| !h.starts_with("[!]")),
            "32 KiB C128 ROM should fit $8000-$FFFF, got {:?}",
            res_32k.hint
        );

        // (2) Plus4Cartridge preserves System::C16 and defaults other systems to System::Plus4
        let plus4_rom = make_cbm_rom(0x4000, [0x4C, 0x0A, 0x80], *b"BOP", 0x02);
        let res_c16 = resolve_for_profile(
            &plus4_rom,
            &System::C16,
            Addr(0x8000),
            Addr(0x8000),
            ImportProfile::Plus4Cartridge,
        );
        assert_eq!(res_c16.origin, Addr(0x8000));
        assert_eq!(res_c16.entry_point, Addr(0x8000));
        assert_eq!(res_c16.suggested_system, Some(System::C16));

        let res_plus4 = resolve_for_profile(
            &plus4_rom,
            &System::C64,
            Addr(0x0000),
            Addr(0x0000),
            ImportProfile::Plus4Cartridge,
        );
        assert_eq!(res_plus4.suggested_system, Some(System::Plus4));
        assert_eq!(
            res_plus4.hint.as_deref(),
            Some("Plus/4 CBM: Entry=$8000 (JMP $800A)")
        );
    }

    #[test]
    fn detect_prg_cartridge_positive_and_basic_negative() {
        let cbm80 = make_cbm80_rom(64, 0x8010, 0x8020);
        assert_eq!(
            detect_prg_cartridge(&cbm80, Addr(0x8000)).profile,
            ImportProfile::C64GenericCbm80
        );

        let a0cbm = make_a0cbm_rom(64, 0xA010, 0xA020);
        assert_eq!(
            detect_prg_cartridge(&a0cbm, Addr(0xA000)).profile,
            ImportProfile::Vic20A0Cbm
        );

        let cbm_low = make_cbm_rom(64, [0x4C, 0x10, 0x80], [0x60, 0xEA, 0xEA], 0x01);
        assert_eq!(
            detect_prg_cartridge(&cbm_low, Addr(0x8000)).profile,
            ImportProfile::C128FunctionRom
        );

        let cbm_high = make_cbm_rom(64, [0x4C, 0x10, 0xC0], [0x60, 0xEA, 0xEA], 0x01);
        assert_eq!(
            detect_prg_cartridge(&cbm_high, Addr(0xC000)).profile,
            ImportProfile::C128FunctionRom
        );

        // Ultimax PRG at $E000 requires valid RESET in ROM
        let mut ultimax_ok = make_ultimax_rom(0x2000, 0xE200, 0xE100, 0xE300);
        ultimax_ok[0x0100] = 0x78; // SEI
        assert_eq!(
            detect_prg_cartridge(&ultimax_ok, Addr(0xE000)).profile,
            ImportProfile::C64Ultimax
        );

        let ultimax_bad_reset = make_ultimax_rom(0x2000, 0xE200, 0x0000, 0xE300);
        assert_eq!(
            detect_prg_cartridge(&ultimax_bad_reset, Addr(0xE000)).profile,
            ImportProfile::Standard,
            "Ultimax PRG with RESET outside ROM must remain Standard"
        );

        // BASIC PRG origins ($0801, $1201, $1C01, $1001) must never promote to cartridge
        let basic_payload = vec![
            0x0B, 0x08, 0x0A, 0x00, 0x9E, 0x32, 0x30, 0x36, 0x31, 0x00, 0x00, 0x00,
        ];
        for basic_origin in [0x0801u16, 0x1201, 0x1C01, 0x1001] {
            let det = detect_prg_cartridge(&basic_payload, Addr(basic_origin));
            assert_eq!(
                det.profile,
                ImportProfile::Standard,
                "BASIC origin ${basic_origin:04X} must remain Standard"
            );
        }
    }

    #[test]
    fn detect_c000_cbm_header_pins_to_c128_without_system_hint() {
        // (a) Neutral $C000 "CBM" ROM with zero C128 hardware references must resolve
        // unambiguously to C128FunctionRom / System::C128 with no "verify System" hint.
        let neutral_c000 = make_cbm_rom(64, [0x4C, 0x10, 0xC0], [0x60, 0xEA, 0xEA], 0x01);
        for (label, det) in [
            (
                "detect_at_origin",
                detect_at_origin(&neutral_c000, Addr(0xC000)),
            ),
            (
                "detect_at_origin_for_system(None)",
                detect_at_origin_for_system(&neutral_c000, Addr(0xC000), None),
            ),
            (
                "detect_prg_cartridge",
                detect_prg_cartridge(&neutral_c000, Addr(0xC000)),
            ),
        ] {
            assert_eq!(
                det.profile,
                ImportProfile::C128FunctionRom,
                "{label}: neutral $C000 CBM must resolve to C128FunctionRom"
            );
            assert_eq!(
                det.suggested_system,
                Some(System::C128),
                "{label}: suggested_system must be System::C128"
            );
            assert_eq!(det.suggested_origin, Some(Addr(0xC000)));
            let summary = det.summary.as_deref().expect("summary must be present");
            assert!(
                summary.starts_with("C128 CBM:") && !summary.contains("verify System"),
                "{label}: expected unambiguous C128 CBM summary, got {summary}"
            );
        }

        // (b) $C000 "CBM" ROM containing a Plus/4 TED address ($FF19) must STILL resolve
        // to C128FunctionRom / System::C128 because Plus/4 carts never map at $C000.
        let mut c000_with_ff19 = neutral_c000;
        c000_with_ff19[0x10..0x13].copy_from_slice(&[0x8D, 0x19, 0xFF]); // STA $FF19
        for (label, det) in [
            (
                "detect_at_origin($FF19)",
                detect_at_origin(&c000_with_ff19, Addr(0xC000)),
            ),
            (
                "detect_at_origin_for_system(None, $FF19)",
                detect_at_origin_for_system(&c000_with_ff19, Addr(0xC000), None),
            ),
            (
                "detect_prg_cartridge($FF19)",
                detect_prg_cartridge(&c000_with_ff19, Addr(0xC000)),
            ),
        ] {
            assert_eq!(
                det.profile,
                ImportProfile::C128FunctionRom,
                "{label}: $C000 CBM with $FF19 must stay C128FunctionRom, not Plus4Cartridge"
            );
            assert_eq!(
                det.suggested_system,
                Some(System::C128),
                "{label}: suggested_system must be System::C128"
            );
            let summary = det.summary.as_deref().expect("summary must be present");
            assert!(
                summary.starts_with("C128 CBM:") && !summary.contains("Plus/4"),
                "{label}: expected C128 CBM summary, got {summary}"
            );
        }
    }

    #[test]
    fn resolve_cbm_profile_error_hints_for_missing_magic_and_invalid_entry() {
        let no_magic = vec![0xEA; 0x1000];
        let res_no_magic = resolve_for_profile(
            &no_magic,
            &System::Plus4,
            Addr(0x8000),
            Addr(0x8000),
            ImportProfile::Plus4Cartridge,
        );
        assert_eq!(
            res_no_magic.hint.as_deref(),
            Some("[!] No CBM signature at $8007")
        );

        let brk_entry = make_cbm_rom(0x1000, [0x00, 0x10, 0x80], [0x60, 0xEA, 0xEA], 0x01);
        let res_bad_entry = resolve_for_profile(
            &brk_entry,
            &System::C128,
            Addr(0xC000),
            Addr(0xC000),
            ImportProfile::C128FunctionRom,
        );
        assert_eq!(
            res_bad_entry.hint.as_deref(),
            Some("[!] Invalid CBM cold entry at $C000")
        );

        let oversized_brk = make_cbm_rom(0x9000, [0x00, 0x10, 0x80], [0x60, 0xEA, 0xEA], 0x01);
        let res_oversized_bad = resolve_for_profile(
            &oversized_brk,
            &System::Plus4,
            Addr(0x8000),
            Addr(0x8000),
            ImportProfile::Plus4Cartridge,
        );
        assert_eq!(
            res_oversized_bad.hint.as_deref(),
            Some("[!] Binary >32 KiB exceeds $8000-$FFFF; invalid CBM cold entry at $8000")
        );
    }
}
