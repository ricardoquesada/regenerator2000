//! Commodore 64 cartridge entry-point detection, vector inspection, and import profile resolution.
//!
//! Identifies `CBM80` autostart headers at `$8000-$8008` and Ultimax 6502 hardware vector tables at
//! `$FFFA-$FFFF` for both `.crt` views and raw `.bin`/`.raw` ROM dumps, and resolves origin and
//! entry-point overrides when switching [`ImportProfile`] in `ImportContextDialog`.

use crate::cpu;
use crate::state::{Addr, System};
use serde::{Deserialize, Serialize};

/// Base load address for C64 Generic (`CBM80`) cartridges (`$8000`).
const CBM80_ORIGIN: u16 = 0x8000;

/// PETSCII `"CBM80"` magic bytes (`$C3 $C2 $CD $38 $30`) at offset `4..9` of a `$8000` cartridge.
pub(crate) const CBM80_MAGIC: &[u8; 5] = b"\xC3\xC2\xCD\x38\x30";

/// Exclusive upper bound of the 64 KiB 6502 address space (`$10000`).
pub(crate) const ADDRESS_SPACE_END: usize = 0x1_0000;

/// Maximum byte size of the Ultimax `ROMH` window (`$E000-$FFFF`, 8 KiB).
const ULTIMAX_MAX_ROMH_LEN: usize = 0x2000;

/// Maximum byte size addressable starting at `$8000` (`$8000-$FFFF`, 32 KiB).
const CBM80_MAX_WINDOW_LEN: usize = 0x8000;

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
pub enum ImportProfile {
    /// Plain binary or PRG without cartridge vector semantics.
    #[default]
    Standard,
    /// C64 Generic cartridge with `CBM80` autostart header at `$8000-$8008`.
    C64GenericCbm80,
    /// C64 Ultimax cartridge mapped at top of 64 KiB space (`$E000`/`$F000`/`$F800`..=`$FFFF`).
    C64Ultimax,
}

impl ImportProfile {
    /// All selectable profiles in UI cycle order.
    pub const ALL: [Self; 3] = [Self::Standard, Self::C64GenericCbm80, Self::C64Ultimax];

    /// Human-readable display label for `ImportContextDialog`.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Standard => "Standard",
            Self::C64GenericCbm80 => "C64 Generic (CBM80)",
            Self::C64Ultimax => "C64 Ultimax",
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

/// Result of analyzing a ROM buffer (`.crt` view or raw `.bin`/`.raw`) for cartridge vectors.
#[must_use]
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CartridgeDetection {
    /// Detected import profile.
    pub profile: ImportProfile,
    /// Suggested target system (always `Some(System::C64)` when a C64 cartridge profile matches).
    pub suggested_system: Option<System>,
    /// Suggested load origin address.
    pub suggested_origin: Option<Addr>,
    /// Primary execution entry point (`CBM80` cold-start or Ultimax `RESET`).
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

/// Analyzes `data` assuming it is mapped in 6502 memory starting at `origin`.
///
/// Checks for a `CBM80` header first when `origin == Addr(0x8000)`, then checks for an
/// Ultimax `$FFFA-$FFFF` hardware vector table when `origin + data.len() == $10000`.
/// Returns [`CartridgeDetection::default()`] ([`ImportProfile::Standard`]) when neither matches.
pub fn detect_at_origin(data: &[u8], origin: Addr) -> CartridgeDetection {
    if origin == Addr(CBM80_ORIGIN)
        && let Some(detection) = detect_cbm80(data, origin)
    {
        return detection;
    }

    if let Some(detection) = detect_ultimax_at_origin(data, origin) {
        return detection;
    }

    CartridgeDetection::default()
}

/// Auto-detects a C64 cartridge profile from a headerless raw `.bin` or `.raw` byte slice.
///
/// Matches unambiguous PETSCII `"CBM80"` headers at bytes `4..9` (assuming `$8000` origin),
/// or applies conservative Ultimax detection for exact `2 KiB`, `4 KiB`, or `8 KiB` `ROMH`
/// images whose `$FFFC` RESET vector targets a valid non-`BRK` 6502 instruction before `$FFFA`.
pub fn detect_raw_binary(data: &[u8]) -> CartridgeDetection {
    if let Some(detection) = detect_cbm80(data, Addr(CBM80_ORIGIN)) {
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
        ImportProfile::C64GenericCbm80 => resolve_cbm80_profile(data),
        ImportProfile::C64Ultimax => resolve_ultimax_profile(data),
    }
}

/// Resolves [`ProfileResolution`] for [`ImportProfile::C64GenericCbm80`].
fn resolve_cbm80_profile(data: &[u8]) -> ProfileResolution {
    let origin = Addr(CBM80_ORIGIN);
    let oversized = data.len() > CBM80_MAX_WINDOW_LEN;

    if let Some(detection) = detect_cbm80(data, origin) {
        let entry_point = detection.entry_point.unwrap_or(origin);
        let hint = if oversized {
            detection
                .summary
                .map(|summary| format!("[!] Binary >32 KiB exceeds $8000-$FFFF ({summary})"))
        } else {
            detection.summary
        };

        return ProfileResolution {
            origin,
            entry_point,
            suggested_system: Some(System::C64),
            hint,
        };
    }

    let hint = if oversized {
        "[!] Binary >32 KiB exceeds $8000-$FFFF; no CBM80 signature at $8004"
    } else {
        "[!] No CBM80 signature at $8004"
    };

    ProfileResolution {
        origin,
        entry_point: origin,
        suggested_system: Some(System::C64),
        hint: Some(hint.to_string()),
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
    if data.len() < 9 || data.get(4..9) != Some(CBM80_MAGIC) {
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
            kind: CartridgeVectorKind::Cbm80ColdStart,
            vector_addr: origin,
            target: cold,
            target_in_rom: is_plausible_6502_entry(data, origin, cold),
        },
        CartridgeVector {
            kind: CartridgeVectorKind::Cbm80WarmStart,
            vector_addr: Addr(origin.0.wrapping_add(2)),
            target: warm,
            target_in_rom: is_plausible_6502_entry(data, origin, warm),
        },
    ];

    Some(CartridgeDetection {
        profile: ImportProfile::C64GenericCbm80,
        suggested_system: Some(System::C64),
        suggested_origin: Some(origin),
        entry_point: Some(cold),
        vectors,
        summary: Some(format!(
            "CBM80: Cold=${cold_addr:04X}, Warm=${warm_addr:04X}"
        )),
    })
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
    let reset_in_rom = detection
        .vectors
        .iter()
        .find(|vec| vec.kind == CartridgeVectorKind::HardwareReset)
        .is_some_and(|vec| vec.target_in_rom);

    if !reset_in_rom {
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
            ],
            "ImportProfile::ALL must match UI cycle order"
        );
        let expected_labels = ["Standard", "C64 Generic (CBM80)", "C64 Ultimax"];
        for (profile, expected) in ImportProfile::ALL.iter().zip(expected_labels.iter()) {
            assert_eq!(profile.label(), *expected, "label mismatch for {profile:?}");
        }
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
}
